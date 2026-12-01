import type { MicConfig, MicKeepAliveMode } from "../bindings";

const WAV_SAMPLE_RATE = 16_000;
export const MIN_RECORDING_MS = 300;
export const MIC_STATUS_CHANNEL = "nihonco-mic-status";

export interface MicStatus {
  label: string | null;
  bluetooth: boolean;
  mode: MicKeepAliveMode;
}

export interface RecordedAudio {
  wavBase64: string;
  durationMs: number;
}

interface Capture {
  id: number;
  chunks: Float32Array[];
  ready: boolean;
  flush?: { resolve: () => void; reject: (error: Error) => void };
}

interface CaptureGraph {
  stream?: MediaStream;
  context?: AudioContext;
  source?: MediaStreamAudioSourceNode;
  node?: AudioWorkletNode;
  opening?: Promise<void>;
  failure?: Error;
  stale?: boolean;
}

const BLUETOOTH_MIC = /hands[\s_-]*free|bluetooth|bth[\s_-]*hf|\bag[\s_-]*audio\b|airpods|免提|ハンズフリー|ブルートゥース|蓝牙|藍牙/i;

export class MicRecorder {
  private capture: Capture | null = null;
  private graph: CaptureGraph | null = null;
  private config: MicConfig | null = null;
  private label: string | null = null;
  private deviceId = "";
  private deviceRevision = 0;
  private nextCaptureId = 0;
  private idleTimer = 0;
  private idleSince = performance.now();
  private disposed = false;

  constructor(
    private readonly onStatus: (status: MicStatus) => void,
    private readonly onError: (error: unknown) => void,
  ) {
    navigator.mediaDevices?.addEventListener("devicechange", this.onDeviceChange);
  }

  get status(): MicStatus {
    const bluetooth = BLUETOOTH_MIC.test(this.label ?? "");
    const mode = bluetooth && this.config?.autoDowngradeBluetooth
      ? "onDemand"
      : this.config?.mode ?? "onDemand";
    return { label: this.label, bluetooth, mode };
  }

  configure(config: MicConfig): void {
    const previous = this.config;
    this.config = config;
    this.onStatus(this.status);
    if (previous?.mode === config.mode && previous.releaseAfterSecs === config.releaseAfterSecs &&
        previous.autoDowngradeBluetooth === config.autoDowngradeBluetooth) return;
    if (previous?.mode !== config.mode) this.idleSince = performance.now();
    void this.refreshDevice().finally(() => this.reconcileIdle()).catch(this.onError);
  }

  private onDeviceChange = () => {
    void this.refreshDevice(true).finally(() => this.reconcileIdle()).catch(this.onError);
  };

  private async refreshDevice(deviceChanged = false): Promise<void> {
    const revision = ++this.deviceRevision;
    if (!navigator.mediaDevices?.enumerateDevices) return;
    const devices = await navigator.mediaDevices.enumerateDevices();
    if (this.disposed || revision !== this.deviceRevision) return;

    const inputs = devices.filter((device) => device.kind === "audioinput");
    const input = inputs.find((device) => device.deviceId === "default") ?? inputs[0];
    const id = input?.deviceId ?? "";
    const label = input?.label ||
      (!deviceChanged ? this.graph?.stream?.getAudioTracks()[0]?.label || this.label : null);
    const name = label?.replace(/^(?:default|默认值?|預設值?|デフォルト)\s*[-–—:]\s*/i, "") ?? null;
    const changed = deviceChanged && (
      (!!this.deviceId && !!id && this.deviceId !== id) ||
      (!!this.label && this.label !== name)
    );
    this.deviceId = id;
    this.label = name;
    if (changed && this.graph) this.graph.stale = true;
    this.onStatus(this.status);
  }

  private reconcileIdle(): void {
    if (this.disposed || !this.config || this.capture) return;
    clearTimeout(this.idleTimer);
    if (this.graph?.stale) void this.closeGraph().catch(this.onError);
    const { mode } = this.status;
    if (mode === "alwaysOn") {
      if (!this.graph) void this.ensureGraph().opening?.catch(this.onError);
    } else if (this.graph && mode === "timed") {
      const remaining = this.config.releaseAfterSecs * 1000 - (performance.now() - this.idleSince);
      this.idleTimer = window.setTimeout(() => {
        if (!this.capture) void this.closeGraph().catch(this.onError);
      }, Math.max(0, remaining));
    } else {
      void this.closeGraph().catch(this.onError);
    }
  }

  private ensureGraph(): CaptureGraph {
    if (this.graph) return this.graph;
    const graph: CaptureGraph = {};
    this.graph = graph;
    graph.opening = this.openGraph(graph);
    return graph;
  }

  private async openGraph(graph: CaptureGraph): Promise<void> {
    try {
      if (!navigator.mediaDevices?.getUserMedia) throw new Error("当前环境无法访问麦克风");
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: { deviceId: "default", channelCount: 1, echoCancellation: false },
      });
      if (this.graph !== graph) {
        stream.getTracks().forEach((track) => track.stop());
        return;
      }
      graph.stream = stream;
      for (const track of stream.getAudioTracks()) {
        track.onended = () => this.failGraph(graph, new Error("麦克风已断开"));
      }
      // Capture permission exposes device labels that were previously redacted.
      void this.refreshDevice().then(() => {
        if (this.graph === graph) this.reconcileIdle();
      }).catch(this.onError);

      const context = new AudioContext();
      graph.context = context;
      await context.audioWorklet.addModule(new URL("./capture.worklet.js", import.meta.url));
      if (this.graph !== graph) return;

      const source = context.createMediaStreamSource(stream);
      graph.source = source;
      const node = new AudioWorkletNode(context, "nihonco-mic-capture", {
        channelCount: 1,
        channelCountMode: "explicit",
        channelInterpretation: "speakers",
      });
      graph.node = node;
      node.port.onmessage = ({ data }: MessageEvent<{ id: number; samples?: Float32Array }>) => {
        const capture = this.capture;
        if (this.graph !== graph || !capture || data.id !== capture.id) return;
        if (data.samples) capture.chunks.push(data.samples);
        else capture.flush?.resolve();
      };
      node.onprocessorerror = () => this.failGraph(graph, new Error("麦克风音频处理失败"));
      source.connect(node);
      // The worklet outputs silence and only forwards samples while its gate is open.
      node.connect(context.destination);
      if (context.state === "suspended") {
        void context.resume().catch((error) => {
          if (this.graph === graph) this.onError(error);
        });
      }
    } catch (error) {
      if (this.graph !== graph) return;
      await this.closeGraph();
      throw error;
    }
  }

  private failGraph(graph: CaptureGraph, error: Error): void {
    if (this.graph !== graph) return;
    graph.failure = error;
    if (this.capture) {
      this.capture.flush?.reject(error);
    } else {
      this.onError(error);
      void this.closeGraph().catch(this.onError);
    }
  }

  async start(): Promise<void> {
    if (this.capture) throw new Error("录音已启动");
    if (this.disposed) throw new Error("录音器已关闭");
    clearTimeout(this.idleTimer);
    const capture: Capture = { id: ++this.nextCaptureId, chunks: [], ready: false };
    this.capture = capture;
    try {
      const graph = this.ensureGraph();
      // Resume from the input gesture when the graph was prepared before autoplay was allowed.
      const resume = graph.context?.state === "suspended" ? graph.context.resume() : undefined;
      await Promise.all([graph.opening, resume]);
      if (this.capture !== capture) return;
      if (graph.failure) throw graph.failure;
      if (!graph.node || !graph.context) throw new Error("麦克风尚未就绪");
      if (graph.context.state === "suspended") await graph.context.resume();
      if (this.capture !== capture) return;
      graph.node.port.postMessage({ action: "start", id: capture.id });
      capture.ready = true;
    } catch (error) {
      if (this.capture === capture) {
        this.capture = null;
        await this.closeGraph();
      }
      throw error;
    }
  }

  async stop(): Promise<RecordedAudio> {
    const capture = this.capture;
    const graph = this.graph;
    if (!capture?.ready || !graph?.node || !graph.context || capture.flush) {
      throw new Error("麦克风尚未就绪");
    }

    const { node, context } = graph;
    const { chunks } = capture;
    try {
      if (graph.failure) throw graph.failure;
      await new Promise<void>((resolve, reject) => {
        const timeout = window.setTimeout(() => reject(new Error("读取录音超时")), 1500);
        capture.flush = {
          resolve: () => { clearTimeout(timeout); resolve(); },
          reject: (error) => { clearTimeout(timeout); reject(error); },
        };
        node.port.postMessage({ action: "stop", id: capture.id });
      });
    } catch (error) {
      graph.stale = true;
      throw error;
    } finally {
      if (this.capture === capture) {
        this.capture = null;
        await this.finishCapture();
      }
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
    const capture = this.capture;
    if (!capture) return;
    this.capture = null;
    capture.flush?.reject(new Error("录音已取消"));
    this.graph?.node?.port.postMessage({ action: "discard", id: capture.id });
    await this.finishCapture();
  }

  async dispose(): Promise<void> {
    this.disposed = true;
    clearTimeout(this.idleTimer);
    navigator.mediaDevices?.removeEventListener("devicechange", this.onDeviceChange);
    this.capture?.flush?.reject(new Error("录音已取消"));
    this.capture = null;
    await this.closeGraph();
  }

  private async finishCapture(): Promise<void> {
    this.idleSince = performance.now();
    if (this.status.mode === "onDemand" || this.graph?.stale) await this.closeGraph();
    this.reconcileIdle();
  }

  private async closeGraph(): Promise<void> {
    const graph = this.graph;
    if (!graph) return;
    this.graph = null;
    graph.stream?.getTracks().forEach((track) => {
      track.onended = null;
      track.stop();
    });
    graph.source?.disconnect();
    graph.node?.port.close();
    graph.node?.disconnect();
    if (graph.context && graph.context.state !== "closed") await graph.context.close();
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

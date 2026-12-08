import type { RubySpan } from "../bindings";

let nextPlaybackId = Date.now() * 1000;

interface Playback {
  id?: number;
  announced?: Promise<void>;
  sources: Set<AudioBufferSourceNode>;
  nextStart: number;
  stopped: Promise<void>;
  cancel: () => void;
}

export function splitSpeech(text: string): string[] {
  const sentences = text.match(/[^。！？!?]*[。！？!?]+[」』）】”’]*|[^。！？!?]+/gu) ?? [];
  const chunks: string[] = [];
  let pending = "";
  for (const sentence of sentences) {
    pending += sentence;
    if ((pending.match(/[\p{L}\p{N}]/gu)?.length ?? 0) < 3) continue;
    chunks.push(pending.trim());
    pending = "";
  }
  if (pending.trim()) {
    if (chunks.length) chunks[chunks.length - 1] += pending.trimEnd();
    else if (/[\p{L}\p{N}]/u.test(pending)) chunks.push(pending.trim());
  }
  return chunks;
}

// Chat previews use the first complete sentence, including short acknowledgements.
export function splitChatSpeech(text: string): string[] {
  const first = text.match(/^[^。！？!?]*[。！？!?]+[」』）】”’]*/u)?.[0];
  if (!first || !/[\p{L}\p{N}]/u.test(first)) return splitSpeech(text);
  return [first.trim(), ...splitSpeech(text.slice(first.length))];
}

export function speechRuby(text: string, sentences: readonly string[], ruby?: RubySpan[]): (RubySpan[] | null)[] {
  if (!ruby?.length) return sentences.map(() => null);
  const surface = ruby.map((span) => span.text).join("");
  if (surface.trim() !== text.trim()) return sentences.map(() => null);
  const ranges = ruby.map((span) => ({ span, start: 0, end: 0 }));
  let offset = 0;
  for (const range of ranges) {
    range.start = offset;
    offset += range.span.text.length;
    range.end = offset;
  }
  let cursor = 0;
  return sentences.map((sentence) => {
    const start = surface.indexOf(sentence, cursor);
    if (start < 0) return null;
    const end = cursor = start + sentence.length;
    const spans: RubySpan[] = [];
    for (const range of ranges) {
      const from = Math.max(start, range.start) - range.start;
      const to = Math.min(end, range.end) - range.start;
      if (from >= to) continue;
      if (range.span.reading && (from !== 0 || to !== range.span.text.length)) return null;
      spans.push({ ...range.span, text: range.span.text.slice(from, to) });
    }
    return spans;
  });
}

function startOffset(buffer: AudioBuffer): number {
  // Trim quiet VOICEVOX padding at the start of a turn, keeping 10 ms before speech.
  let silentFrames = Math.min(buffer.length, Math.floor(buffer.sampleRate * 0.1));
  for (let channel = 0; channel < buffer.numberOfChannels; channel++) {
    const samples = buffer.getChannelData(channel);
    for (let index = 0; index < silentFrames; index++) {
      if (Math.abs(samples[index]) > 0.001) {
        silentFrames = index;
        break;
      }
    }
  }
  return Math.max(0, silentFrames / buffer.sampleRate - 0.01);
}

export function referenceEnvelope(buffer: AudioBuffer, offset: number, silence: number): number[] {
  const channels = Array.from({ length: buffer.numberOfChannels }, (_, i) => buffer.getChannelData(i));
  const width = Math.max(1, Math.round(buffer.sampleRate * 0.020));
  const frames: number[] = [];
  for (let at = Math.round(offset * buffer.sampleRate); at < buffer.length; at += width) {
    const end = Math.min(at + width, buffer.length);
    let power = 0;
    for (let i = at; i < end; ++i) {
      let mono = 0;
      for (const samples of channels) mono += samples[i];
      power += (mono / channels.length) ** 2;
    }
    frames.push(10 * Math.log10(Math.max(1e-10, power / (end - at))));
  }
  for (let i = 0; i < Math.round(silence / 0.02); ++i) frames.push(-100);
  return frames;
}

export class AvatarAudioPlayer {
  onReferenceEnvelope?: (id: number, framesDbfs: number[]) => void | Promise<void>;
  get playbackId() { return this.playback?.id; }

  async chime() {
    const context = this.context;
    if (context?.state !== "running") return;
    const duration = 0.065;
    const clip = context.createBuffer(1, Math.ceil(context.sampleRate * duration), context.sampleRate);
    const samples = clip.getChannelData(0);
    for (let index = 0; index < samples.length; index++) {
      const time = index / context.sampleRate;
      samples[index] = Math.sin(2 * Math.PI * 740 * time) * 0.018 * Math.exp(-86 * time);
    }
    await this.playSequence([""], async () => clip);
  }

  constructor(private readonly notifyPlayback?: (id: number, playing: boolean) => Promise<void>) { }
  private context: AudioContext | null = null;
  private analyser: AnalyserNode | null = null;
  private playback: Playback | null = null;
  private mouthCallback: ((rms: number) => void) | null = null;
  private playingCallback: ((playing: boolean) => void) | null = null;
  private frame = 0;

  onMouth(callback: (rms: number) => void): void {
    this.mouthCallback = callback;
  }

  onPlaying(callback: (playing: boolean) => void): void {
    this.playingCallback = callback;
  }

  get playing(): boolean {
    return !!this.playback?.sources.size;
  }

  get unlocked(): boolean {
    return this.context?.state === "running";
  }

  async tryStartupUnlock(): Promise<boolean> {
    let timeout = 0;
    try {
      return await Promise.race([
        this.unlock().then(() => this.unlocked),
        new Promise<false>((resolve) => { timeout = window.setTimeout(() => resolve(false), 250); }),
      ]);
    } catch (error) {
      if (error instanceof DOMException && error.name === "NotAllowedError") return false;
      throw error;
    } finally {
      clearTimeout(timeout);
    }
  }

  // Call from a user gesture so WebView2 permits playback after asynchronous IPC.
  async unlock(): Promise<void> {
    if (!this.context) {
      const context = new AudioContext();
      const analyser = context.createAnalyser();
      analyser.fftSize = 512;
      analyser.connect(context.destination);
      this.context = context;
      this.analyser = analyser;
    }
    if (this.context.state === "suspended") {
      await this.context.resume();
    }
  }

  playWavBase64(wavBase64: string): Promise<void> {
    return this.playSequence([wavBase64], async (wav) => wav).then(() => undefined);
  }

  async playSequence(
    sentences: readonly string[],
    synthesize: (sentence: string, index: number) => Promise<string | AudioBuffer>,
    { requireAudible = false, skipSilent = false } = {},
  ): Promise<boolean> {
    if (!sentences.length) return false;
    this.stop();
    let cancel!: () => void;
    const stopped = new Promise<void>((resolve) => { cancel = resolve; });
    const playback: Playback = { stopped, cancel, nextStart: 0, sources: new Set() };
    this.playback = playback;
    try {
      return await Promise.race([this.schedule(playback, sentences, synthesize, requireAudible ? "reject" : skipSilent ? "skip" : "play"), stopped.then(() => false)]);
    } finally {
      if (this.playback === playback) this.stop();
      if (playback.id !== undefined) {
        try { await playback.announced; } finally { await this.notifyPlayback?.(playback.id, false); }
      }
    }
  }

  private async schedule(
    playback: Playback,
    sentences: readonly string[],
    synthesize: (sentence: string, index: number) => Promise<string | AudioBuffer>,
    silentClip: "play" | "reject" | "skip",
  ): Promise<boolean> {
    await this.unlock();
    let playedClip = false;
    const finished: Promise<void>[] = [];
    for (const [index, sentence] of sentences.entries()) {
      // Keep two clips ahead of the current clip without filling the native worker queue.
      if (finished.length === 3) await Promise.race([finished.shift()!, playback.stopped]);
      if (this.playback !== playback) return false;
      const wav = await synthesize(sentence, index);
      if (this.playback !== playback) return false;
      const context = this.context!;
      const analyser = this.analyser!;
      const buffer = typeof wav === "string"
        ? await context.decodeAudioData(Uint8Array.from(atob(wav), (character) => character.charCodeAt(0)).buffer)
        : wav;
      if (this.playback !== playback) return false;
      if (silentClip !== "play" && !Array.from({ length: buffer.numberOfChannels }, (_, channel) => channel)
        .some((channel) => buffer.getChannelData(channel).some((sample) => Math.abs(sample) > (silentClip === "reject" ? 0.001 : 0)))) {
        if (silentClip === "reject") throw new Error("唤醒短回应没有声音");
        // No audio to protect; in particular, don't start an echo cooldown for an all-zero WAV.
        continue;
      }

      if (!playedClip && (this.notifyPlayback || this.onReferenceEnvelope)) {
        playback.id = ++nextPlaybackId;
        playback.announced = this.notifyPlayback?.(playback.id, true);
        await playback.announced;
        if (this.playback !== playback) return false;
      }
      const source = context.createBufferSource();
      source.buffer = buffer;
      source.connect(analyser);
      const start = Math.max(playback.nextStart, context.currentTime);
      const offset = playedClip ? 0 : startOffset(buffer);
      // Leave a natural breath pause between sentences so cloud/neural TTS clips never rush together.
      const hasMore = index + 1 < sentences.length;
      const pauseSec = !hasMore ? 0 : /[。！？!?…]+["」』）)]*$/u.test(sentence.trim()) ? 0.26 : 0.15;
      if (playback.id !== undefined && this.onReferenceEnvelope) {
        await this.onReferenceEnvelope(playback.id, referenceEnvelope(buffer, offset, pauseSec));
        if (this.playback !== playback) { source.disconnect(); return false; }
      }
      const actualStart = Math.max(context.currentTime, start);
      source.start(actualStart, offset);
      playedClip = true;
      playback.nextStart = actualStart + buffer.duration - offset + pauseSec;
      const wasPlaying = this.playing;
      playback.sources.add(source);
      finished.push(new Promise<void>((resolve) => {
        source.onended = () => {
          source.disconnect();
          playback.sources.delete(source);
          if (this.playback === playback && !this.playing) this.resetMouth();
          resolve();
        };
      }));
      if (!wasPlaying) {
        this.playingCallback?.(true);
        this.measureMouth(analyser);
      }
    }
    await Promise.race([Promise.all(finished), playback.stopped]);
    return playedClip && this.playback === playback;
  }

  private measureMouth(analyser: AnalyserNode): void {
    const samples = new Float32Array(analyser.fftSize);
    let envelope = 0;
    const tick = () => {
      analyser.getFloatTimeDomainData(samples);
      let power = 0;
      for (const sample of samples) power += sample * sample;
      const rms = Math.sqrt(power / samples.length);
      envelope += (rms - envelope) * (rms > envelope ? 0.55 : 0.25);
      this.mouthCallback?.(envelope);
      this.frame = requestAnimationFrame(tick);
    };
    this.frame = requestAnimationFrame(tick);
  }

  private resetMouth(): void {
    cancelAnimationFrame(this.frame);
    this.frame = 0;
    this.mouthCallback?.(0);
    this.playingCallback?.(false);
  }

  stop(): void {
    const playback = this.playback;
    if (!playback) return;
    this.playback = null;
    playback.cancel();
    for (const source of playback.sources) {
      source.onended = null;
      source.stop();
      source.disconnect();
    }
    playback.sources.clear();
    if (this.frame) this.resetMouth();
  }

  async dispose(): Promise<void> {
    this.stop();
    const context = this.context;
    this.analyser?.disconnect();
    this.analyser = null;
    this.context = null;
    this.mouthCallback = null;
    this.playingCallback = null;
    if (context) await context.close();
  }
}

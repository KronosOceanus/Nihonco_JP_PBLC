const LEAD_IN_SECONDS = 0.08;

interface Playback {
  wavBase64: string;
  resolve: () => void;
  reject: (error: unknown) => void;
}

export class AvatarAudioPlayer {
  private context: AudioContext | null = null;
  private analyser: AnalyserNode | null = null;
  private source: AudioBufferSourceNode | null = null;
  private queue: Playback[] = [];
  private current: Playback | null = null;
  private mouthCallback: ((rms: number) => void) | null = null;
  private frame = 0;

  onMouth(callback: (rms: number) => void): void {
    this.mouthCallback = callback;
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
    return new Promise((resolve, reject) => {
      this.queue.push({ wavBase64, resolve, reject });
      void this.playNext();
    });
  }

  private async playNext(): Promise<void> {
    if (this.current) return;
    const next = this.queue.shift();
    if (!next) return;
    this.current = next;
    try {
      await this.unlock();
      if (this.current !== next) return;
      const context = this.context!;
      const analyser = this.analyser!;
      const bytes = Uint8Array.from(atob(next.wavBase64), (character) => character.charCodeAt(0));
      const buffer = await context.decodeAudioData(bytes.buffer);
      if (this.current !== next) return;

      const leadIn = Math.round(LEAD_IN_SECONDS * buffer.sampleRate);
      const padded = context.createBuffer(buffer.numberOfChannels, leadIn + buffer.length, buffer.sampleRate);
      for (let channel = 0; channel < buffer.numberOfChannels; channel++) {
        padded.copyToChannel(buffer.getChannelData(channel), channel, leadIn);
      }
      const source = context.createBufferSource();
      source.buffer = padded;
      source.connect(analyser);
      this.source = source;
      source.onended = () => {
        if (this.current !== next) return;
        this.resetPlayback();
        next.resolve();
        void this.playNext();
      };
      source.start();
      this.measureMouth(analyser);
    } catch (error) {
      if (this.current !== next) return;
      this.resetPlayback();
      next.reject(error);
      void this.playNext();
    }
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

  private resetPlayback(): void {
    if (this.source) {
      this.source.onended = null;
      this.source.disconnect();
    }
    this.source = null;
    this.current = null;
    cancelAnimationFrame(this.frame);
    this.mouthCallback?.(0);
  }

  stop(): void {
    this.source?.stop();
    this.current?.resolve();
    for (const queued of this.queue) queued.resolve();
    this.queue = [];
    this.resetPlayback();
  }

  async dispose(): Promise<void> {
    this.stop();
    const context = this.context;
    this.analyser?.disconnect();
    this.analyser = null;
    this.context = null;
    this.mouthCallback = null;
    if (context) await context.close();
  }
}

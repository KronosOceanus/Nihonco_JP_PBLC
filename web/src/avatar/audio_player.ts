/**
 * WebAudio playback queue, speech interruption, and real-time RMS mouth envelope emitter.
 * Track C (M1) implements full queue & AnalyserNode RMS smoothing here.
 */
export class AvatarAudioPlayer {
  private onMouthCallback: ((rms: number) => void) | null = null;

  onMouth(cb: (rms: number) => void): void {
    this.onMouthCallback = cb;
  }

  async playWavBase64(_wavBase64: string): Promise<void> {
    this.onMouthCallback?.(0);
  }

  stop(): void {
    this.onMouthCallback?.(0);
  }
}

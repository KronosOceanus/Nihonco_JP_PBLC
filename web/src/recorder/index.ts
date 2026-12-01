/**
 * Microphone capture, 16kHz mono PCM/WAV encoding, and frontend VAD / duration guard.
 * Track C (M1) implements WebAudio AudioWorklet / MediaStream capture here.
 */
export interface RecordedAudio {
  wavBase64: string;
  durationMs: number;
}

export class MicRecorder {
  async start(): Promise<void> {}

  async stop(): Promise<RecordedAudio> {
    return { wavBase64: "", durationMs: 0 };
  }
}

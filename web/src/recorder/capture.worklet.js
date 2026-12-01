class MicCaptureProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.buffer = new Float32Array(2048);
    this.length = 0;
    this.recording = null;
    this.port.onmessage = ({ data: { action, id } }) => {
      if (action === "start") {
        this.length = 0;
        this.recording = id;
      } else if (id === this.recording) {
        if (action === "stop") {
          this.sendSamples();
          this.port.postMessage({ id });
        }
        this.length = 0;
        this.recording = null;
      }
    };
  }

  sendSamples() {
    if (!this.length) return;
    const samples = this.buffer.slice(0, this.length);
    this.port.postMessage({ id: this.recording, samples }, [samples.buffer]);
    this.length = 0;
  }

  process(inputs) {
    if (this.recording === null) return true;
    const channel = inputs[0]?.[0];
    if (!channel) return true;
    for (const value of channel) {
      this.buffer[this.length++] = value;
      if (this.length === this.buffer.length) this.sendSamples();
    }
    return true;
  }
}

registerProcessor("nihonco-mic-capture", MicCaptureProcessor);

class MicCaptureProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.buffer = new Float32Array(2048);
    this.length = 0;
    this.finished = false;
    this.port.onmessage = () => {
      this.finished = true;
      this.sendSamples();
      this.port.postMessage("flushed");
    };
  }

  sendSamples() {
    if (!this.length) return;
    const samples = this.buffer.slice(0, this.length);
    this.port.postMessage(samples, [samples.buffer]);
    this.length = 0;
  }

  process(inputs) {
    if (this.finished) return false;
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

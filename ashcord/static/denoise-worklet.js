// CrabCord denoise AudioWorklet: RNNoise (nnnoiseless -> WASM)
// Frames: 480 samples @ 48 kHz (10 ms). Render quantum: 128 samples.
class DenoiseProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.ready = false;
    this.enabled = true;
    this.wasm = null;
    this.inBuf = new Float32Array(480);
    this.inFill = 0;
    this.outBuf = new Float32Array(480);
    this.outRead = 0;
    this.outFill = 0;
    this.prob = 0;
    this.frames = 0;

    this.port.onmessage = (e) => {
      const d = e.data;
      if (d.type === 'init') {
        WebAssembly.instantiate(d.bytes, {})
          .then(({ instance }) => {
            this.wasm = instance.exports;
            this.wasm.denoise_init();
            this.inPtr = this.wasm.denoise_input_ptr();
            this.outPtr = this.wasm.denoise_output_ptr();
            this.ready = true;
            this.port.postMessage({ type: 'ready' });
          })
          .catch((err) => this.port.postMessage({ type: 'error', message: String(err) }));
      } else if (d.type === 'toggle') {
        this.enabled = d.enabled;
        this.inFill = 0; this.outRead = 0; this.outFill = 0;
      }
    };
  }

  processFrame() {
    const w = this.wasm;
    const mem = w.memory.buffer;
    new Float32Array(mem, this.inPtr, 480).set(this.inBuf);
    this.prob = w.denoise_run();
    this.outBuf.set(new Float32Array(mem, this.outPtr, 480));
    this.outRead = 0;
    this.outFill = 480;
    if (++this.frames % 8 === 0) {
      this.port.postMessage({ type: 'vad', prob: this.prob });
    }
  }

  process(inputs, outputs) {
    const input = inputs[0] && inputs[0][0];
    const outChans = outputs[0];
    if (!outChans || !outChans.length) return true;
    const output = outChans[0];
    if (!input) { output.fill(0); return true; }

    if (!this.ready || !this.enabled) {
      for (const ch of outChans) ch.set(input);
      return true;
    }

    // Push input into 480-sample frame accumulator.
    let off = 0;
    while (off < input.length) {
      const take = Math.min(480 - this.inFill, input.length - off);
      this.inBuf.set(input.subarray(off, off + take), this.inFill);
      this.inFill += take;
      off += take;
      if (this.inFill === 480) {
        this.processFrame();
        this.inFill = 0;
      }
    }

    // Pull processed samples (silence during initial priming).
    let o = 0;
    while (o < output.length) {
      if (this.outRead >= this.outFill) { output.fill(0, o); break; }
      const take = Math.min(output.length - o, this.outFill - this.outRead);
      output.set(this.outBuf.subarray(this.outRead, this.outRead + take), o);
      this.outRead += take;
      o += take;
    }
    for (let c = 1; c < outChans.length; c++) outChans[c].set(output);
    return true;
  }
}
registerProcessor('denoise-processor', DenoiseProcessor);

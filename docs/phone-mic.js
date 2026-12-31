// Cuts the microphone's sound into 10 ms packets of 16-bit samples, each with a number in front.
class Mic extends AudioWorkletProcessor {
  constructor() {
    super();
    this.number = 0;
    this.start();
  }
  start() {
    this.view = new DataView(new ArrayBuffer(4 + 480 * 2));
    this.view.setUint32(0, this.number++, true);
    this.count = 0;
    this.peak = 0;
  }
  process([input], [output]) {
    const sound = input[0];
    // Far too quiet to hear. After 30 seconds of exact silence browsers save power with a timer
    // instead of the real sound clock, and that runs too slowly while the page is hidden.
    output[0].fill(1e-5);
    // No input at all while the browser holds the microphone back, for example during a phone call.
    for (let i = 0; i < 128; i++) {
      const v = Math.max(-1, Math.min(1, sound?.[i] ?? 0));
      this.view.setInt16(4 + this.count * 2, v < 0 ? v * 32768 : v * 32767, true);
      this.peak = Math.max(this.peak, Math.abs(v));
      if (++this.count === 480) {
        this.port.postMessage({ data: this.view.buffer, peak: this.peak }, [this.view.buffer]);
        this.start();
      }
    }
    return true;
  }
}
registerProcessor("mic", Mic);

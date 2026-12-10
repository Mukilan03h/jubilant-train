// Runs inside the meeting page before any of the page's own scripts (Playwright init script).
// Collects every incoming WebRTC audio track, mixes them at 16 kHz and hands 16-bit PCM blocks to the bot
// through the `__meetilyPcm` binding. Independent of the meeting site's layout (FR-11.4).
//
// A silent constant source keeps the audio clock running while nobody is connected, so the recording's
// timeline matches wall-clock time from the moment capture starts.
(() => {
  // Only the top-level page records: two frames writing to one recording would interleave.
  if (window.top !== window || window.__meetilyCapture) return;
  const SAMPLE_RATE = 16000;
  const BLOCK = 4000; // 250 ms
  const Original = window.RTCPeerConnection;
  if (!Original) return;

  const state = { ctx: null, mixer: null, started: false, tracks: new Map(), pending: [] };
  window.__meetilyCapture = state;

  const workletSource = `
    class MeetilyCapture extends AudioWorkletProcessor {
      constructor() {
        super();
        this.buf = new Int16Array(${BLOCK});
        this.n = 0;
        this.peak = 0;
      }
      process(inputs) {
        const ch = inputs[0] && inputs[0][0];
        const len = ch ? ch.length : 128;
        for (let i = 0; i < len; i++) {
          let v = ch ? ch[i] : 0;
          v = v > 1 ? 1 : v < -1 ? -1 : v;
          const a = v < 0 ? -v : v;
          if (a > this.peak) this.peak = a;
          this.buf[this.n++] = v < 0 ? v * 0x8000 : v * 0x7fff;
          if (this.n === this.buf.length) {
            this.port.postMessage({ pcm: this.buf.buffer, peak: this.peak }, [this.buf.buffer]);
            this.buf = new Int16Array(${BLOCK});
            this.n = 0;
            this.peak = 0;
          }
        }
        return true;
      }
    }
    registerProcessor('meetily-capture', MeetilyCapture);
  `;

  function toBase64(buffer) {
    const bytes = new Uint8Array(buffer);
    let s = '';
    for (let i = 0; i < bytes.length; i += 0x8000) {
      s += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
    }
    return btoa(s);
  }

  function emit(event) {
    try {
      if (window.__meetilyEvent) window.__meetilyEvent(JSON.stringify(event));
    } catch (_) {}
  }

  async function start() {
    if (state.started) return;
    state.started = true;
    try {
      const ctx = new AudioContext({ sampleRate: SAMPLE_RATE });
      const url = URL.createObjectURL(new Blob([workletSource], { type: 'application/javascript' }));
      await ctx.audioWorklet.addModule(url);
      URL.revokeObjectURL(url);
      const mixer = ctx.createGain();
      const silence = ctx.createConstantSource();
      silence.offset.value = 0;
      silence.connect(mixer);
      silence.start();
      const node = new AudioWorkletNode(ctx, 'meetily-capture', { numberOfInputs: 1, numberOfOutputs: 1, channelCount: 1, channelCountMode: 'explicit' });
      node.port.onmessage = (e) => {
        try {
          if (window.__meetilyPcm) window.__meetilyPcm(toBase64(e.data.pcm), e.data.peak);
        } catch (_) {}
      };
      mixer.connect(node);
      // The worklet only runs while connected to the destination; the gain keeps the bot silent locally.
      const mute = ctx.createGain();
      mute.gain.value = 0;
      node.connect(mute).connect(ctx.destination);
      if (ctx.state !== 'running') await ctx.resume().catch(() => {});
      state.ctx = ctx;
      state.mixer = mixer;
      emit({ type: 'capture-started', sampleRate: ctx.sampleRate });
      for (const t of state.pending.splice(0)) connect(t);
    } catch (err) {
      emit({ type: 'capture-error', error: String(err && err.message ? err.message : err) });
    }
  }

  function connect(track) {
    if (state.tracks.has(track.id) || track.readyState === 'ended') return;
    if (!state.ctx) {
      state.pending.push(track);
      start();
      return;
    }
    const stream = new MediaStream([track]);
    // Chromium only feeds remote WebRTC audio into Web Audio while a media element plays the stream.
    const el = new Audio();
    el.muted = true;
    el.srcObject = stream;
    el.play().catch(() => {});
    const source = state.ctx.createMediaStreamSource(stream);
    source.connect(state.mixer);
    state.tracks.set(track.id, { source, el });
    emit({ type: 'track-added', id: track.id, count: state.tracks.size });
    track.addEventListener('ended', () => {
      const t = state.tracks.get(track.id);
      if (!t) return;
      t.source.disconnect();
      t.el.srcObject = null;
      state.tracks.delete(track.id);
      emit({ type: 'track-ended', id: track.id, count: state.tracks.size });
    });
  }

  class MeetilyPeerConnection extends Original {
    constructor(...args) {
      super(...args);
      this.addEventListener('track', (e) => {
        if (e.track && e.track.kind === 'audio') connect(e.track);
      });
    }
  }
  window.RTCPeerConnection = MeetilyPeerConnection;
  if (window.webkitRTCPeerConnection) window.webkitRTCPeerConnection = MeetilyPeerConnection;

  // Start the clock once the bot is told it has joined (see bot.ts), or on the first incoming track.
  window.__meetilyStartCapture = start;
})();

// A short two-note chime for "the uploads finished" (settings: doneSound), synthesised with
// Web Audio so there is no sound file to ship. Shared by web/ and ui/.
//
// Browsers only let a page make sound after the user interacted with it; an upload always
// starts with a click or a drop, so by the time the queue finishes that has happened. If the
// context still cannot start (autoplay policy, no audio device), the chime is skipped silently:
// it is a nicety, and the on-screen message says the same thing.

let ctx = null;

export function chime({ failed = false } = {}) {
  try {
    ctx ??= new (window.AudioContext || window.webkitAudioContext)();
    if (ctx.state === "suspended") ctx.resume().catch(() => {});
    const t0 = ctx.currentTime + 0.02;
    // rising for success, falling for "some failed"
    const notes = failed ? [660, 440] : [660, 990];
    notes.forEach((f, i) => {
      const o = ctx.createOscillator();
      const g = ctx.createGain();
      o.type = "sine";
      o.frequency.value = f;
      const t = t0 + i * 0.14;
      g.gain.setValueAtTime(0.0001, t);
      g.gain.exponentialRampToValueAtTime(0.25, t + 0.015);
      g.gain.exponentialRampToValueAtTime(0.0001, t + 0.35);
      o.connect(g).connect(ctx.destination);
      o.start(t);
      o.stop(t + 0.4);
    });
  } catch {
    // no Web Audio: nothing to do
  }
}

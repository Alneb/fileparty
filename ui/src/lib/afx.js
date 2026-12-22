// The music player's sound effects (upstream's `afilt` + `mpss`: ml_eq, ml_drc, ml_ss), the
// part with no browser in it: the stored preferences and their limits, the equalizer's filter
// plan, and one step of skip silence. afx.svelte.js builds the Web Audio graph from these;
// test/afx-test.mjs checks them.

/// The equalizer's bands (Hz), upstream's: one per octave, 31 Hz to 16 kHz. The first is a
/// low shelf, the last a high shelf, the rest peaking filters.
export const BANDS = [31.25, 62.5, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
export const BAND_LABELS = ["31", "63", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
const Q = 1.1; // about one octave wide: neighbouring bands blend without gaps or ripples

/// Named equalizer curves (dB per band). "upstream" is the stock UI's default curve.
export const PRESETS = Object.freeze({
  flat: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
  upstream: [4, 3, 2, 1, 0, 0, 1, 2, 3, 4],
  bass: [6, 5, 4, 2, 0, 0, 0, 0, 0, 0],
  treble: [0, 0, 0, 0, 0, 1, 2, 4, 5, 6],
  vocal: [-2, -2, -1, 0, 2, 3, 3, 2, 0, -1],
  loudness: [5, 4, 2, 0, -1, -1, 0, 2, 4, 5],
});

/// The limits of every number the user can set: [min, max, default]. The compressor's are
/// the Web Audio DynamicsCompressorNode's own ranges; its defaults are upstream's.
export const LIMITS = Object.freeze({
  gain: [-12, 12, 0], // one band, dB
  boost: [-6, 6, 0], // the level after the equalizer, dB (on top of its automatic headroom)
  width: [0, 2, 1], // stereo width: 0 mono, 1 as recorded, 2 wider
  threshold: [-100, 0, -24], // compressor, dB
  knee: [0, 40, 30], // dB
  ratio: [1, 20, 12],
  attack: [0, 1, 0.01], // s
  release: [0, 1, 0.25], // s
  ssDb: [-90, -20, -60], // skip silence: quieter than this (dBFS peak) is silence
  ssStart: [0, 50, 5], // … looked for in the first this many % of a track
  ssEnd: [0, 50, 5], // … and the last
  ssSpeed: [1.5, 8, 5], // … and played this many times faster (muted)
});

const num = (v, [min, max, def]) => (Number.isFinite(v) ? Math.max(min, Math.min(max, v)) : def);

/// Stored preferences (anything: an old version, a hand edit, null) → valid preferences.
export function normalizeFx(p) {
  p = p && typeof p === "object" ? p : {};
  const gains = Array.isArray(p.gains) && p.gains.length === BANDS.length ? p.gains : PRESETS.flat;
  const out = {
    eq: p.eq === true,
    drc: p.drc === true,
    ss: p.ss === true,
    gains: gains.map((g) => num(g, LIMITS.gain)),
  };
  for (const k of ["boost", "width", "threshold", "knee", "ratio", "attack", "release", "ssDb", "ssStart", "ssEnd", "ssSpeed"])
    out[k] = num(p[k], LIMITS[k]);
  return out;
}

/// The preset whose curve `gains` is, or "" (a curve of the user's own).
export function presetOf(gains) {
  return Object.keys(PRESETS).find((k) => PRESETS[k].every((g, i) => g === gains[i])) || "";
}

export const dbToGain = (db) => Math.pow(10, db / 20);

/// What the equalizer is made of: the band filters, and the gain in front of them. A raised
/// band would clip a full-scale recording, so the level is first lowered by the largest
/// boost (automatic headroom), then `boost` is added. Flat bands are left out (a 0 dB filter
/// changes nothing but costs work).
export function eqPlan(f) {
  const top = Math.max(0, ...f.gains);
  return {
    pregain: dbToGain(f.boost - top),
    filters: f.gains
      .map((g, i) => ({
        type: i === 0 ? "lowshelf" : i === BANDS.length - 1 ? "highshelf" : "peaking",
        freq: BANDS[i],
        q: Q,
        gain: g,
      }))
      .filter((b) => b.gain !== 0),
    // the channel mix for the stereo width: left' = a·L + b·R, right' = b·L + a·R (upstream's)
    width: f.width === 1 ? null : { a: (1 + f.width) / 2, b: (1 - f.width) / 2 },
  };
}

/// The compressor's settings, for a DynamicsCompressorNode.
export function drcPlan(f) {
  return { threshold: f.threshold, knee: f.knee, ratio: f.ratio, attack: f.attack, release: f.release };
}

const SS_EASE = 0.2; // each step moves the speed and the volume this far towards their target

/// One step of skip silence (every 25 ms while a track plays): near the start or the end of a
/// track (`ssStart` / `ssEnd` % of its length), sound quieter than `ssDb` plays `ssSpeed`×
/// faster and muted, easing in; anywhere else, or as soon as there is sound, the track plays
/// normally at once. `peak` is the loudest sample of the last few ms (0..1).
/// Returns the playback rate and the volume (0..1) to set.
export function silenceStep({ time, dur, peak, rate, gain }, f) {
  const edge = dur > 0 && (time < (dur * f.ssStart) / 100 || time > dur * (1 - f.ssEnd / 100));
  if (!edge || peak >= dbToGain(f.ssDb)) return { rate: 1, gain: 1, silent: false };
  const ease = (v, to) => (Math.abs(to - v) > 0.01 ? v + (to - v) * SS_EASE : to);
  return { rate: ease(rate, f.ssSpeed), gain: ease(gain, 0), silent: true };
}

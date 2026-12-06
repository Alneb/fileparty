// The music player's sound effects in the browser (Web Audio): equalizer, compressor (volume
// leveller), skip silence. afx.js has the numbers; FxPanel.svelte the controls; the player
// (player.svelte.js) registers its two <audio> elements here and tells which one is playing.
//
// The graph:  element A ┐
//                       ├→ input ─┬→ [width] → [compressor] → pregain → [bands…] → mute → speakers
//             element B ┘         └→ analyser (skip silence listens before the effects)
//
// Nothing is built until an effect is first switched on: until then the elements play straight
// to the speakers, exactly as without this module. Once an element feeds Web Audio it cannot be
// taken back (createMediaElementSource is once per element), so switching everything off
// rewires `input` straight to the speakers instead.
//
// Limits:
//  - The app on another address than the server (`?server=`): the browser hands Web Audio
//    silence from a cross-origin <audio> without CORS, so the effects stay off and say why.
//  - On iPhones and iPads, music through Web Audio can stop when the screen locks (a WebKit
//    limit); the panel says so.
import { CROSS_ORIGIN } from "./api.js";
import { normalizeFx, eqPlan, drcPlan, silenceStep } from "./afx.js";

const STORE = "cpp-afx";

function load() {
  try {
    return normalizeFx(JSON.parse(localStorage.getItem(STORE) || "{}"));
  } catch {
    return normalizeFx({});
  }
}

export const fx = $state({ ...load(), problem: "" });

/// Whether any effect is on.
export function fxOn() {
  return fx.eq || fx.drc || fx.ss;
}

let ctx = null;
let input = null; // where the elements' sources meet
let analyser = null;
let mute = null; // skip silence's volume, last before the speakers
let comp = null; // the compressor while it is in the graph (for its gain reduction)
let stage = []; // the nodes between input and mute, rebuilt on every change
const els = [];
const sources = new Map();
let current = () => null; // the playing element (the player's)
let timer = 0;
let peakBuf = null;

function save() {
  try {
    const { problem, ...prefs } = fx;
    localStorage.setItem(STORE, JSON.stringify(prefs));
  } catch {
    // private mode / blocked storage: the settings last for this page only
  }
}

/// Changes settings (any of normalizeFx's keys) and applies them at once.
export function setFx(patch) {
  const next = normalizeFx({ ...fx, ...patch });
  Object.assign(fx, next);
  save();
  apply();
}

/// The player hands over each <audio> element it makes, and how to find the playing one.
export function fxRegister(el, playing) {
  els.push(el);
  current = playing;
  if (fxOn()) apply();
}

/// Call before playing: a context made without a user gesture starts suspended.
export function fxResume() {
  if (ctx && ctx.state === "suspended") ctx.resume().catch(() => {});
}

/// The compressor's current gain reduction in dB (0 when it is off), for the panel's meter.
export function drcReduction() {
  return comp ? Math.abs(comp.reduction?.value ?? comp.reduction ?? 0) : 0;
}

function why() {
  if (CROSS_ORIGIN) return "the effects need the app and the server on the same address";
  if (typeof AudioContext === "undefined" && typeof webkitAudioContext === "undefined")
    return "this browser has no Web Audio";
  return "";
}

function ensureGraph() {
  if (ctx) return true;
  try {
    ctx = new (window.AudioContext || window.webkitAudioContext)();
  } catch (e) {
    fx.problem = `cannot start the audio effects: ${e.message || e}`;
    return false;
  }
  input = ctx.createGain();
  // a mono track is spread to both channels, so the width mix always gets two
  input.channelCount = 2;
  input.channelCountMode = "explicit";
  input.channelInterpretation = "speakers";
  analyser = ctx.createAnalyser();
  analyser.fftSize = 512;
  input.connect(analyser);
  mute = ctx.createGain();
  mute.connect(ctx.destination);
  return true;
}

/// (Re)builds the effect chain from `fx`.
function apply() {
  fx.problem = fxOn() ? why() : "";
  if (fx.problem || (!ctx && !fxOn()) || !els.length) {
    tick();
    return;
  }
  if (!ensureGraph()) return;
  for (const el of els)
    if (!sources.has(el)) {
      const s = ctx.createMediaElementSource(el);
      s.connect(input);
      sources.set(el, s);
    }
  for (const n of stage) n.disconnect();
  input.disconnect();
  input.connect(analyser);
  stage = [];
  comp = null;

  // the chain as [entry, exit] pairs, linked in order
  const parts = [];
  const plan = fx.eq ? eqPlan(fx) : null;
  if (plan?.width) parts.push(widthMix(plan.width));
  if (fx.drc) {
    comp = ctx.createDynamicsCompressor();
    for (const [k, v] of Object.entries(drcPlan(fx))) comp[k].value = v;
    stage.push(comp);
    parts.push([comp, comp]);
  }
  if (plan) {
    const pre = ctx.createGain();
    pre.gain.value = plan.pregain;
    stage.push(pre);
    parts.push([pre, pre]);
    for (const b of plan.filters) {
      const f = ctx.createBiquadFilter();
      f.type = b.type;
      f.frequency.value = b.freq;
      f.Q.value = b.q;
      f.gain.value = b.gain;
      stage.push(f);
      parts.push([f, f]);
    }
  }
  let at = input;
  for (const [entry, exit] of parts) {
    at.connect(entry);
    at = exit;
  }
  at.connect(mute);
  mute.gain.value = 1;
  fxResume();
  tick();
}

/// left' = a·L + b·R, right' = b·L + a·R.
function widthMix({ a, b }) {
  const split = ctx.createChannelSplitter(2);
  const merge = ctx.createChannelMerger(2);
  const g = (v) => {
    const n = ctx.createGain();
    n.gain.value = v;
    stage.push(n);
    return n;
  };
  const ll = g(a), lr = g(b), rl = g(b), rr = g(a); // <from><to>
  split.connect(ll, 0);
  split.connect(lr, 0);
  split.connect(rl, 1);
  split.connect(rr, 1);
  ll.connect(merge, 0, 0);
  rl.connect(merge, 0, 0);
  lr.connect(merge, 0, 1);
  rr.connect(merge, 0, 1);
  stage.push(split, merge);
  return [split, merge];
}

// ---- skip silence ---------------------------------------------------------------------------

/// Starts or stops the 25 ms loop, and puts every element back to normal speed when it stops.
function tick() {
  const want = fx.ss && !fx.problem && ctx;
  if (want && !timer) timer = setInterval(listen, 25);
  if (!want && timer) {
    clearInterval(timer);
    timer = 0;
  }
  if (!want) normal();
}

function normal() {
  for (const el of els) if (el.playbackRate !== 1) el.playbackRate = 1;
  if (mute) mute.gain.value = 1;
}

function listen() {
  const el = current();
  for (const o of els) if (o !== el && o.playbackRate !== 1) o.playbackRate = 1; // a track that ended fast
  if (!el || el.paused) return;
  if (!peakBuf) peakBuf = new Float32Array(analyser.fftSize);
  analyser.getFloatTimeDomainData(peakBuf);
  let peak = 0;
  for (let i = 0; i < peakBuf.length; i++) peak = Math.max(peak, Math.abs(peakBuf[i]));
  const dur = Number.isFinite(el.duration) ? el.duration : 0;
  const s = silenceStep({ time: el.currentTime, dur, peak, rate: el.playbackRate, gain: mute.gain.value }, fx);
  if (el.playbackRate !== s.rate) el.playbackRate = s.rate;
  if (mute.gain.value !== s.gain) mute.gain.value = s.gain;
}

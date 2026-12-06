// Unit tests for the player's sound effects (src/lib/afx.js), its clipboard texts
// (src/lib/trackinfo.js) and the conversion choice (src/lib/acode.js audioSources), plain node.
import { normalizeFx, eqPlan, silenceStep, presetOf, PRESETS, LIMITS, dbToGain } from "../src/lib/afx.js";
import { nowPlayingText, m3uText, trackLabel } from "../src/lib/trackinfo.js";
import { audioSources } from "../src/lib/acode.js";

let fails = 0;
const eq = (name, got, want) => {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) fails++;
  console.log(`  ${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : `\n       got  ${JSON.stringify(got)}\n       want ${JSON.stringify(want)}`}`);
};
const near = (a, b) => Math.abs(a - b) < 1e-9;

console.log("afx: preferences");
{
  const d = normalizeFx(null);
  eq("defaults: all off, flat, upstream's compressor", [d.eq, d.drc, d.ss, d.gains, d.threshold, d.ratio], [false, false, false, PRESETS.flat, -24, 12]);
  const bad = normalizeFx({ eq: "yes", gains: [1, 2], threshold: 50, ratio: "x", width: -3, ssSpeed: 100 });
  eq("bad values fall back or clamp", [bad.eq, bad.gains, bad.threshold, bad.ratio, bad.width, bad.ssSpeed], [false, PRESETS.flat, 0, 12, 0, LIMITS.ssSpeed[1]]);
  const g = normalizeFx({ gains: [99, -99, 0, 0, 0, 0, 0, 0, 0, NaN] }).gains;
  eq("band gains clamp to ±12, NaN → 0", g, [12, -12, 0, 0, 0, 0, 0, 0, 0, 0]);
  eq("preset of a curve", [presetOf(PRESETS.upstream), presetOf([1, 0, 0, 0, 0, 0, 0, 0, 0, 0])], ["upstream", ""]);
}

console.log("afx: equalizer plan");
{
  const flat = eqPlan(normalizeFx({ eq: true }));
  eq("flat: no filters, unity level, no width mix", [flat.filters.length, flat.pregain, flat.width], [0, 1, null]);
  const up = eqPlan(normalizeFx({ eq: true, gains: PRESETS.upstream }));
  eq("upstream curve: 8 filters (the two 0 dB bands left out)", up.filters.length, 8);
  eq("first a low shelf, last a high shelf", [up.filters[0].type, up.filters.at(-1).type, up.filters[1].type], ["lowshelf", "highshelf", "peaking"]);
  eq("headroom: the level drops by the largest boost (4 dB)", near(up.pregain, dbToGain(-4)), true);
  const cut = eqPlan(normalizeFx({ eq: true, gains: [-6, 0, 0, 0, 0, 0, 0, 0, 0, 0], boost: 2 }));
  eq("only cuts: no headroom needed, the boost applies", near(cut.pregain, dbToGain(2)), true);
  const mono = eqPlan(normalizeFx({ eq: true, width: 0 }));
  eq("width 0 = mono: both channels half and half", mono.width, { a: 0.5, b: 0.5 });
  const wide = eqPlan(normalizeFx({ eq: true, width: 2 }));
  eq("width 2: the other channel subtracted", wide.width, { a: 1.5, b: -0.5 });
}

console.log("afx: skip silence");
{
  const f = normalizeFx({ ss: true }); // first / last 5 %, −60 dB, 5×
  const quiet = dbToGain(-70), loud = dbToGain(-20);
  const s0 = { time: 1, dur: 100, peak: quiet, rate: 1, gain: 1 };
  const a = silenceStep(s0, f);
  eq("silence at the start: speeds up and mutes, easing in", [a.silent, a.rate > 1 && a.rate < 5, a.gain < 1 && a.gain > 0], [true, true, true]);
  let st = { ...s0 };
  for (let i = 0; i < 60; i++) {
    const r = silenceStep(st, f);
    st = { ...st, rate: r.rate, gain: r.gain };
  }
  eq("…and settles at 5× and silent", [st.rate, st.gain], [5, 0]);
  eq("sound comes back: normal at once", silenceStep({ ...st, peak: loud }, f), { rate: 1, gain: 1, silent: false });
  eq("a quiet passage mid-track is left alone", silenceStep({ ...s0, time: 50 }, f).silent, false);
  eq("silence at the end is skipped too", silenceStep({ ...s0, time: 97 }, f).silent, true);
  eq("unknown length: never", silenceStep({ ...s0, dur: 0 }, f).silent, false);
}

console.log("trackinfo");
{
  const t = { name: "03 x.flac", vpath: "/m/03 x.flac", tags: { artist: "A", title: "T", album: "Al", ".dur": 245 } };
  eq("label from tags", trackLabel(t), "A – T");
  eq("label without tags is the name", trackLabel({ name: "n.mp3" }), "n.mp3");
  eq("np line", nowPlayingText(t, 83, 0), "np: A – T (Al) [1:23/4:05]");
  eq("m3u entry", m3uText(t, "https://h/m/03%20x.flac", 0), "#EXTM3U\n#EXTINF:245,A – T\nhttps://h/m/03%20x.flac\n");
  eq("m3u: a line break in a tag cannot end the entry", m3uText({ name: "a", tags: { title: "x\ny" } }, "u", 0).split("\n")[1], "#EXTINF:-1,x y");
}

console.log("acode: the conversion choice");
{
  // a browser that plays these types (canPlayType answers "maybe" for them only)
  const plays = new Set(["audio/flac", "audio/mpeg", "audio/mp4", 'audio/ogg; codecs="opus"', "audio/ogg"]);
  globalThis.document = { createElement: () => ({ canPlayType: (t) => (plays.has(t) ? "maybe" : "") }) };
  const fu = (v) => "/f" + v;
  const flac = { vpath: "/a.flac", ext: "flac", kind: "audio" };
  const m4a = { vpath: "/a.m4a", ext: "m4a", kind: "audio" };
  const ogg = { vpath: "/a.ogg", ext: "ogg", kind: "audio" };
  const wma = { vpath: "/a.wma", ext: "wma", kind: "audio" };
  eq("flac converted by default (upstream), original as fallback", audioSources(flac, fu, { to: "auto", flac: true }), ["/f/a.flac?th=opus", "/f/a.flac"]);
  eq("flac original when asked", audioSources(flac, fu, { to: "auto", flac: false }), ["/f/a.flac", "/f/a.flac?th=opus"]);
  eq("m4a original unless asked", audioSources(m4a, fu, { aac: false }), ["/f/a.m4a", "/f/a.m4a?th=opus"]);
  eq("m4a converted when asked, to the chosen target", audioSources(m4a, fu, { to: "mp3", aac: true }), ["/f/a.m4a?th=mp3", "/f/a.m4a"]);
  eq("mp3 chosen: ogg is converted too", audioSources(ogg, fu, { to: "mp3" }), ["/f/a.ogg?th=mp3", "/f/a.ogg"]);
  eq("a format the browser cannot play: the transcode only", audioSources(wma, fu, { to: "caf" }), ["/f/a.wma?th=caf"]);
  eq("an unknown target means auto", audioSources(wma, fu, { to: "nope" }), ["/f/a.wma?th=opus"]);
  eq("a video as sound: transcode first", audioSources({ vpath: "/v.mkv", ext: "mkv", kind: "video" }, fu, {}), ["/f/v.mkv?th=opus", "/f/v.mkv"]);
  delete globalThis.document;
}

if (fails) {
  console.log(`afx-test: ${fails} FAILED`);
  process.exit(1);
}
console.log("afx-test: all passed");

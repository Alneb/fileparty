// Where each video was left, in localStorage: { vpath: { t, d, at } }. Only the last 300 are
// kept. A video is resumed when it was left after the first 15 s and more than 20 s before
// the end; finishing it forgets the spot.
const KEY = "fp.resume";
const KEEP = 300;

function load() {
  try { return JSON.parse(localStorage.getItem(KEY) || "{}") || {}; } catch { return {}; }
}
function store(m) {
  try { localStorage.setItem(KEY, JSON.stringify(m)); } catch {}
}

export function resumeAt(vpath, dur) {
  const r = load()[vpath];
  if (!r || !(r.t > 15)) return 0;
  const d = dur || r.d;
  return d && r.t > d - 20 ? 0 : r.t;
}

export function remember(vpath, t, d) {
  const m = load();
  if (!(t > 15) || (d && t > d - 20)) delete m[vpath];
  else m[vpath] = { t: Math.floor(t), d: Math.floor(d || 0), at: Date.now() };
  const keys = Object.keys(m);
  if (keys.length > KEEP) keys.sort((a, b) => m[a].at - m[b].at).slice(0, keys.length - KEEP).forEach((k) => delete m[k]);
  store(m);
}

export function forget(vpath) {
  const m = load();
  delete m[vpath];
  store(m);
}

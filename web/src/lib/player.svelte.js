// The music player (upstream's audio player): one per page, at module level,
// so the music goes on while the user browses other folders, opens the lightbox or searches.
// PlayerBar.svelte draws it; App.svelte starts it when an audio file is opened.
//
// Shape:
//  - `player.queue` is the list of tracks (entries from a listing or a search, in on-screen
//    order) and `player.order` the order they play in: 0..n-1, or shuffled with the current
//    track first. `player.pos` is the position in `order`.
//  - Two <audio> elements (never in the DOM, so no component owns them). One plays; the other
//    loads the next track once the current one is near its end, and becomes the playing one
//    when it starts: the next song begins at once instead of after a fetch (near-gapless).
//  - Each element tries the track's sources in order (acode.js `audioSources`: the original,
//    or the server's transcode when this browser cannot decode the format).
//  - At the end of the queue, `repeat` decides: REPEAT.all starts it over, REPEAT.off stops,
//    REPEAT.folder goes on with the next folder that has music (nextfolder.js: the tree in
//    reading order, so the next album). REPEAT.one plays the same track again.
//  - `player.stopAfter` (one-shot, not saved): the current track plays to its end and the
//    player then stops there, whatever `repeat` says; the flag clears itself when it fires.
//  - The OS sees it through navigator.mediaSession: media keys, the lock screen, the cover.
//  - Sound effects (equalizer, compressor, skip silence) are afx.svelte.js's: both elements
//    are handed to it, and it routes them through Web Audio once an effect is on.
import { fileUrl, thumbUrl, list, parentVpath, shareRoot, isRealPicture } from "./api.js";
import { audioSources } from "./acode.js";
import { audioConv, settings } from "./settings.svelte.js";
import { fxRegister, fxResume } from "./afx.svelte.js";
import { nextFolderTracks } from "./nextfolder.js";

/// What happens when a track ends.
export const REPEAT = Object.freeze({ all: "all", folder: "folder", one: "one", off: "off" });
const REPEAT_NEXT = { all: "folder", folder: "one", one: "off", off: "all" }; // the button's cycle
const PRELOAD_S = 30; // load the next track when this many seconds are left
const STORE = "cpp-player"; // localStorage: { repeat, shuffle, volume }

function loadPrefs() {
  try {
    const p = JSON.parse(localStorage.getItem(STORE) || "{}");
    return {
      repeat: Object.values(REPEAT).includes(p.repeat) ? p.repeat : REPEAT.all,
      shuffle: p.shuffle === true,
      volume: Number.isFinite(p.volume) ? Math.max(0, Math.min(1, p.volume)) : 1,
    };
  } catch {
    return { repeat: REPEAT.all, shuffle: false, volume: 1 };
  }
}
function savePrefs() {
  try {
    localStorage.setItem(STORE, JSON.stringify({ repeat: player.repeat, shuffle: player.shuffle, volume: player.volume }));
  } catch {
    // private mode / blocked storage: the choice lasts for this page only
  }
}

export const player = $state({
  queue: [],
  order: [],
  pos: -1,
  playing: false,
  loading: false, // waiting for data (start, seek, a slow link)
  time: 0,
  dur: 0,
  converted: false, // playing the server's transcode, not the original
  cover: "", // the track's embedded cover (a thumbnail URL), "" when it has none
  wave: "", // the track's waveform picture (`?th=p`, white on transparent), "" when none
  stopAfter: false, // stop when the current track ends (one-shot)
  error: "", // the last track that could not play, and why
  ...loadPrefs(),
});

/// The track at the play position, or null when nothing is queued.
export function nowPlaying() {
  return player.pos >= 0 ? player.queue[player.order[player.pos]] || null : null;
}

// ---- the two elements --------------------------------------------------------------------
// Each carries what it holds: `entry` (or null), `srcs` (the sources to try) and `step` (the
// one in use). `els[0]` plays; `els[1]` is the next track, preloaded (or idle).
let els = null;
let failsInARow = 0; // tracks that would not play one after another: stop at a whole queue's worth

function make() {
  const a = new Audio();
  a.preload = "auto";
  a.entry = null;
  a.addEventListener("error", () => onError(a));
  a.addEventListener("ended", () => a === els[0] && onEnded());
  a.addEventListener("timeupdate", () => a === els[0] && onTime());
  a.addEventListener("durationchange", () => a === els[0] && onTime());
  a.addEventListener("playing", () => {
    if (a !== els[0]) return;
    player.playing = true;
    player.loading = false;
    failsInARow = 0;
    osState("playing");
  });
  a.addEventListener("pause", () => {
    if (a !== els[0] || !a.paused) return; // the pause of the track before, told late
    player.playing = false;
    player.loading = false;
    osState("paused");
  });
  a.addEventListener("waiting", () => a === els[0] && (player.loading = true));
  a.addEventListener("canplay", () => a === els[0] && (player.loading = false));
  fxRegister(a, () => els?.[0]);
  return a;
}
function elements() {
  if (!els) {
    els = [make(), make()];
    setupMediaSession();
  }
  return els;
}

function load(el, entry) {
  el.entry = entry;
  el.srcs = audioSources(entry, fileUrl, audioConv());
  el.step = 0;
  el.src = el.srcs[0];
}
function unload(el) {
  el.entry = null;
  el.pause();
  el.removeAttribute("src");
  el.load(); // releases the connection
}

function onError(el) {
  if (!el.entry) return; // the empty src after unload()
  const wanted = !el.paused; // a new src pauses it; one paused while it loaded stays paused
  el.step++;
  if (el.step < el.srcs.length) {
    el.src = el.srcs[el.step];
    if (el === els[0]) {
      player.converted = el.src.includes("th=");
      if (wanted) el.play().catch(() => {});
    }
    return;
  }
  if (el !== els[0]) {
    el.entry = null; // the preload failed: the track gets its own tries when its turn comes
    return;
  }
  // the playing track cannot play at all: say so, and go on with the next (once per track)
  player.error = `${el.entry.name}: this browser cannot play it, and the server could not convert it`;
  player.loading = false;
  player.playing = false;
  if (player.stopAfter) return void (player.stopAfter = false); // it was the last one wanted
  failsInARow++;
  if (failsInARow < player.queue.length && player.repeat !== REPEAT.one) step(1, false);
}

function onEnded() {
  if (player.stopAfter) {
    // paused at the end of this track: play starts it again, next/previous move on as usual
    player.stopAfter = false;
    player.playing = false;
    osState("paused");
    return;
  }
  if (player.repeat === REPEAT.one) {
    els[0].currentTime = 0;
    els[0].play().catch(() => {});
  } else step(1, false);
}

let lastPos = 0;
function onTime() {
  const a = els[0];
  player.time = a.currentTime || 0;
  player.dur = Number.isFinite(a.duration) ? a.duration : 0;
  // the next track starts loading near the end of this one
  if (player.dur && player.dur - player.time < PRELOAD_S) preloadNext();
  // the lock screen's position, every few seconds (it extrapolates in between)
  if (Math.abs(player.time - lastPos) > 4 || player.time < lastPos) {
    lastPos = player.time;
    try {
      if (player.dur) navigator.mediaSession?.setPositionState?.({ duration: player.dur, position: Math.min(player.time, player.dur), playbackRate: a.playbackRate || 1 });
    } catch {
      // some browsers refuse a position state while the duration is still settling
    }
  }
}

/// The position after `pos` going `by` tracks, -1 past the end (wrapping when repeat = all).
function neighbour(by) {
  const n = player.order.length;
  const p = player.pos + by;
  if (p >= 0 && p < n) return p;
  return player.repeat === REPEAT.all && n ? (p + n) % n : -1;
}

function preloadNext() {
  if (player.repeat === REPEAT.one || player.stopAfter) return;
  const p = neighbour(1);
  const next = p >= 0 ? player.queue[player.order[p]] : null;
  if (!next || next === els[0].entry || els[1].entry === next) return;
  load(els[1], next);
}

// ---- playing -----------------------------------------------------------------------------

/// Plays position `pos` of the play order: the preloaded element if it holds that track.
function playAt(pos) {
  elements();
  const entry = player.queue[player.order[pos]];
  if (!entry) return;
  player.pos = pos;
  player.error = "";
  player.time = 0;
  player.dur = +(entry.tags?.[".dur"] || 0) || 0;
  lastPos = 0;
  const [cur, other] = els;
  if (other.entry === entry) {
    els = [other, cur]; // the preloaded one takes over
    unload(cur);
  } else {
    if (other.entry) unload(other);
    cur.pause();
    load(cur, entry);
  }
  player.loading = true;
  player.converted = els[0].src.includes("th=");
  els[0].volume = player.volume;
  fxResume();
  els[0].play().catch((e) => {
    // autoplay refused (no user gesture yet, e.g. a media key after a reload): shown paused.
    // Any other refusal is another track taking over (which loads now), or an error (onError)
    if (e?.name === "NotAllowedError") player.loading = false;
  });
  showInOS(entry);
  showWave(entry);
}

/// The seek bar's waveform (upstream's mt_waves): the server draws it (`?th=p` on a song);
/// a server that cannot answers its placeholder icon, which is not used.
async function showWave(entry) {
  player.wave = "";
  if (!settings.waves) return;
  const src = thumbUrl(entry.vpath, "p");
  if ((await isRealPicture(src)) && nowPlaying() === entry) player.wave = src;
}

function step(by, byHand) {
  // by hand, the end of the queue wraps around unless repeat is off; a track ending stops there
  let p = neighbour(by);
  if (p < 0 && by > 0 && player.repeat === REPEAT.folder) {
    goNextFolder();
    return;
  }
  if (p < 0 && byHand && player.order.length) p = (player.pos + by + player.order.length) % player.order.length;
  if (p < 0) {
    player.playing = false;
    return;
  }
  playAt(p);
}

// A folder walk in progress: its number; starting anything else bumps it, which cancels it.
let walk = 0;

/// The end of the queue with REPEAT.folder: the next folder's tracks become the queue. Stays
/// paused at the end when there is none (end of the tree, or of the share it is in).
async function goNextFolder() {
  const now = nowPlaying();
  if (!now) return;
  const id = ++walk;
  player.loading = true;
  const tracks = await nextFolderTracks(parentVpath(now.vpath), list, {
    top: shareRoot(now.vpath) || "/",
    isCancelled: () => id !== walk,
  });
  if (id !== walk) return;
  player.loading = false;
  if (tracks.length) startQueue(tracks, 0);
  else player.playing = false;
}

function startQueue(tracks, i) {
  walk++;
  player.queue = tracks;
  player.order = makeOrder(tracks.length, i);
  failsInARow = 0;
  // shuffled, the order starts with the chosen track; in order, it is at its own index
  playAt(player.shuffle ? 0 : i);
}

/// Plays `tracks` (audio entries, on-screen order) from `start` (one of them). Opening the
/// track that is already playing pauses or resumes it instead.
export function playTracks(tracks, start) {
  const now = nowPlaying();
  if (now && now.vpath === start.vpath && els) {
    toggle();
    return;
  }
  startQueue(tracks, Math.max(0, tracks.findIndex((t) => t.vpath === start.vpath)));
}

/// 0..n-1, or with shuffle on: `first` first, then the rest in a random order.
function makeOrder(n, first) {
  const idx = [...Array(n).keys()];
  if (!player.shuffle) return idx;
  const rest = idx.filter((i) => i !== first);
  for (let i = rest.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [rest[i], rest[j]] = [rest[j], rest[i]];
  }
  return [first, ...rest];
}

export function toggle() {
  if (!els || !nowPlaying()) return;
  fxResume();
  if (els[0].step >= els[0].srcs?.length) playAt(player.pos); // it could not play: try it again
  else if (els[0].paused) els[0].play().catch(() => {});
  else els[0].pause();
}
export function pausePlayer() {
  els?.[0].pause();
}
export function next() {
  if (nowPlaying()) step(1, true);
}
/// Back to the start of the track if it has played a few seconds, else the previous track.
export function prev() {
  if (!nowPlaying()) return;
  if (els[0].currentTime > 3) els[0].currentTime = 0;
  else step(-1, true);
}
export function seek(sec) {
  if (!els || !nowPlaying()) return;
  els[0].currentTime = Math.max(0, Math.min(sec, player.dur || sec));
  player.time = els[0].currentTime;
}
export function seekBy(sec) {
  if (els) seek(els[0].currentTime + sec);
}
export function setVolume(v) {
  player.volume = Math.max(0, Math.min(1, v));
  if (els) els[0].volume = player.volume;
  savePrefs();
}
export function cycleRepeat() {
  player.repeat = REPEAT_NEXT[player.repeat];
  if (els?.[1].entry) unload(els[1]); // the next track may now be another
  savePrefs();
}
export function toggleShuffle() {
  player.shuffle = !player.shuffle;
  const cur = player.order[player.pos] ?? 0;
  player.order = makeOrder(player.queue.length, cur);
  if (!player.shuffle) player.pos = cur;
  else player.pos = 0;
  if (els?.[1].entry) unload(els[1]);
  savePrefs();
}
/// Stop when the current track ends (toggles; the bar's button).
export function toggleStopAfter() {
  player.stopAfter = !player.stopAfter;
  if (player.stopAfter && els?.[1].entry) unload(els[1]); // no next track to load
}
/// Stops and forgets the queue (the bar's ×).
export function stopPlayer() {
  walk++;
  if (els) els.forEach(unload);
  player.queue = [];
  player.order = [];
  player.pos = -1;
  player.playing = false;
  player.loading = false;
  player.error = "";
  player.stopAfter = false;
  try {
    navigator.mediaSession.metadata = null;
  } catch {}
}

// ---- the OS: media keys, lock screen, notification ---------------------------------------

/// "Artist – Title" when the index has tags, else the file name.
export function trackTitle(e) {
  return e?.tags?.title || e?.name || "";
}
export function trackArtist(e) {
  return [e?.tags?.artist, e?.tags?.album].filter(Boolean).join(" — ");
}

/// The bar and the OS (lock screen, notification) show the track; its cover once known. The
/// server's thumbnail of an audio file is its embedded cover, or a placeholder icon when there
/// is none, which is not shown as if it were a cover (isRealPicture).
async function showInOS(entry) {
  player.cover = "";
  const meta = (artwork) => {
    try {
      if ("mediaSession" in navigator)
        navigator.mediaSession.metadata = new MediaMetadata({
          title: trackTitle(entry),
          artist: entry.tags?.artist || "",
          album: entry.tags?.album || "",
          artwork,
        });
    } catch {}
  };
  meta([]);
  const src = thumbUrl(entry.vpath, "w");
  if (!(await isRealPicture(src)) || nowPlaying() !== entry) return;
  player.cover = src;
  meta([{ src: new URL(src, location.href).href, sizes: "512x512" }]);
}

function osState(s) {
  try {
    navigator.mediaSession.playbackState = s;
  } catch {}
}

function setupMediaSession() {
  const ms = navigator.mediaSession;
  if (!ms) return;
  const on = (action, fn) => {
    try {
      ms.setActionHandler(action, fn);
    } catch {
      // an action this browser does not know
    }
  };
  on("play", () => els[0].play().catch(() => {}));
  on("pause", () => els[0].pause());
  on("previoustrack", prev);
  on("nexttrack", next);
  on("seekbackward", (d) => seekBy(-(d.seekOffset || 10)));
  on("seekforward", (d) => seekBy(d.seekOffset || 10));
  on("seekto", (d) => seek(d.seekTime));
  on("stop", stopPlayer);
}

/// m:ss, or h:mm:ss.
export function clock(s) {
  s = Math.max(0, Math.floor(s || 0));
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), ss = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
}

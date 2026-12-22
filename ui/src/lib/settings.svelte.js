// Per-browser display settings (upstream's "configuration options" panel, `ct_*` / `gt_*`),
// kept in localStorage. One table names every setting with its allowed values and default,
// so a stored value that is not allowed (an old version, a hand edit) falls back to the
// default instead of reaching the UI as something unexpected.
//
// `settings` is reactive (a Svelte rune in a .svelte.js module): components read
// `settings.utc` etc. and re-render when `setSetting` changes it.

const SCHEMA = {
  // colour scheme: follow the system, or force one
  theme: { values: ["auto", "light", "dark"], def: "auto" },
  // dates in the lists: local time, or UTC (upstream ct_utc)
  utc: { values: [false, true], def: false },
  // folders above files whatever the sort (upstream ct_dir1st)
  dirsFirst: { values: [true, false], def: true },
  // "file2" before "file10" (upstream ct_nsort)
  natural: { values: [true, false], def: true },
  // thumbnails: the server's choice (usually cropped to fill), or the whole picture (gt_crop)
  thumbFit: { values: ["server", "fit"], def: "server" },
  // thumbnails at 3× resolution, for big grids on dense screens (gt_3x)
  thumbHiRes: { values: [false, true], def: false },
  // folder READMEs and prologues/epilogues shown above and below the listing (ct_readme)
  readmes: { values: [true, false], def: true },
  // uploads: files sent at once (hashing overlaps sending) (upstream ul_par)
  uploadPar: { values: [3, 1, 2, 4, 6], def: 3 },
  // uploads: when the name exists. "no" = keep both (the upload gets a new name); "newer" =
  // replace if the upload is newer; "always"; "skip" = keep the existing file. Replacing
  // needs delete permission (upstream u2ow; handshake `replace`)
  overwrite: { values: ["no", "newer", "always", "skip"], def: "no" },
  // right-click: the app's own menu, or the browser's (upstream cl_rcm). Shift+right-click
  // always gives the browser's (save image as, open in a new tab, …)
  rightClick: { values: [true, false], def: true },
  // a system notification when the queue finishes while the tab is in the background (cut_nag)
  notify: { values: [false, true], def: false },
  // uploads: the order files go in. "added" = as picked / dropped; "az" = alphabetical by
  // path, so a folder fills in name order (upstream cut_az)
  uploadOrder: { values: ["added", "az"], def: "added" },
  // uploads: only one tab uploads at a time; another tab's queue waits until it is done
  // (upstream cut_flag; a Web Lock, so a closed or crashed tab frees it by itself)
  oneTab: { values: [false, true], def: false },
  // uploads: the most MiB sent in one request, 0 = the server's choice (cfg.u2sz). Smaller
  // requests suit a flaky link or a proxy that buffers bodies (upstream cut_u2sz)
  postMiB: { values: [0, 1, 4, 16, 32, 64], def: 0 },
  // a short chime when the queue finishes (upstream ul_snd)
  doneSound: { values: [false, true], def: false },
  // "download as zip": "" = UTF-8 names (any modern unzipper); "dos" = names in the old DOS
  // code page for tools that ignore the UTF-8 flag; "crc" = that, plus each file's checksum
  // before its data, for unzippers that cannot read streamed zips (reads every file twice)
  zipKind: { values: ["", "dos", "crc"], def: "" },
  // "download as tar": plain, pax headers, or compressed (gz / bz2 / xz; smaller, slower)
  tarKind: { values: ["", "pax", "gz", "bz2", "xz"], def: "" },
  // music: the format the server converts to ("auto" = the best this browser plays; acode.js
  // TARGETS, upstream mt_c2*), and which originals are converted anyway to save bandwidth:
  // flac / wav (upstream's default: yes) and aac / m4a (no). Formats the browser cannot play
  // are always converted.
  convTo: { values: ["auto", "opus", "owa", "caf", "mp3", "flac", "wav"], def: "auto" },
  convFlac: { values: [true, false], def: true },
  convAac: { values: [false, true], def: false },
  // the player's seek bar shows the track's waveform (upstream mt_waves; the server draws it)
  waves: { values: [true, false], def: true },
};

const KEY = "cpp-settings";

/// Whether a right-click (`ev`, a contextmenu event) opens the app's own menu. Every
/// `oncontextmenu` that opens one asks here first, and leaves the event alone when not.
export function ownMenu(ev) {
  return settings.rightClick && !ev.shiftKey;
}

function load() {
  let stored = {};
  try {
    stored = JSON.parse(localStorage.getItem(KEY)) || {};
  } catch {
    stored = {};
  }
  const out = {};
  for (const [k, { values, def }] of Object.entries(SCHEMA))
    out[k] = values.includes(stored[k]) ? stored[k] : def;
  return out;
}

export const settings = $state(load());

/// The allowed values of a setting, for the settings dialog.
export function choices(key) {
  return SCHEMA[key].values;
}

/// Change one setting (an unknown key or a value outside its list is a programming error).
export function setSetting(key, value) {
  const s = SCHEMA[key];
  if (!s || !s.values.includes(value)) throw new Error(`setting ${key}: ${value} is not allowed`);
  settings[key] = value;
  try {
    localStorage.setItem(KEY, JSON.stringify(settings));
  } catch {
    // private mode or full storage: the setting holds for this page only
  }
  if (key === "theme") applyTheme();
}

export function resetSettings() {
  for (const [k, { def }] of Object.entries(SCHEMA)) settings[k] = def;
  try {
    localStorage.removeItem(KEY);
  } catch {}
  applyTheme();
}

// The stylesheet keys its light palette on `<html data-theme="light">`; "auto" resolves it
// from the system setting and follows changes to it.
const dark = typeof matchMedia === "function" ? matchMedia("(prefers-color-scheme: dark)") : null;
export function applyTheme() {
  const t = settings.theme === "auto" ? (dark && !dark.matches ? "light" : "dark") : settings.theme;
  document.documentElement.dataset.theme = t;
}
dark?.addEventListener?.("change", applyTheme);

/// The music conversion choice, as acode.js `audioSources` takes it.
export function audioConv() {
  return { to: settings.convTo, flac: settings.convFlac, aac: settings.convAac };
}

/// The `?th=` value for a thumbnail: webp, plus `f` (fit) and `3` (hi-res) when set.
export function thumbFmt() {
  return "w" + (settings.thumbFit === "fit" ? "f" : "") + (settings.thumbHiRes ? "3" : "");
}

/// `ts` (unix seconds) as `YYYY-MM-DD hh:mm`, in local time or UTC per the setting.
/// An entry's modified time for the viewers' headers and info tables: from `ts` in the app's
/// format (and the UTC setting), the server's `dt` text only when there is no `ts`.
export function entryDate(e) {
  return e?.ts ? fmtTs(e.ts, { seconds: true }) : e?.dt || "";
}

export function fmtTs(ts, { seconds = false } = {}) {
  const d = new Date(ts * 1000);
  if (isNaN(d)) return "";
  const p = (n) => String(n).padStart(2, "0");
  const u = settings.utc;
  const [y, mo, da, h, mi, se] = u
    ? [d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), d.getUTCHours(), d.getUTCMinutes(), d.getUTCSeconds()]
    : [d.getFullYear(), d.getMonth(), d.getDate(), d.getHours(), d.getMinutes(), d.getSeconds()];
  return `${y}-${p(mo + 1)}-${p(da)} ${p(h)}:${p(mi)}${seconds ? ":" + p(se) : ""}${u ? "Z" : ""}`;
}

/// A date for a file name, "YYYY-MM-DD HH-MM-SS" (or without the seconds): local time unless the
/// UTC setting is on, like `fmtTs`; colons are left out (not allowed in Windows names).
export function fileStamp(date = new Date(), seconds = true) {
  const p = (n) => String(n).padStart(2, "0");
  const u = settings.utc;
  const [y, mo, da, h, mi, se] = u
    ? [date.getUTCFullYear(), date.getUTCMonth(), date.getUTCDate(), date.getUTCHours(), date.getUTCMinutes(), date.getUTCSeconds()]
    : [date.getFullYear(), date.getMonth(), date.getDate(), date.getHours(), date.getMinutes(), date.getSeconds()];
  return `${y}-${p(mo + 1)}-${p(da)} ${p(h)}-${p(mi)}${seconds ? "-" + p(se) : ""}`;
}

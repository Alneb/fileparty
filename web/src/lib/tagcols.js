// Media-tag columns in the list view (upstream's tag columns from the index: artist, title,
// album, duration, bitrate, …; the server lists the keys present in a folder as `taglist`).
// Sorting on a tag uses the key `tag:<name>`; hidden columns are remembered per browser.

const HIDE_KEY = "cpp-hidecols";

// one collator for every comparison: localeCompare with options sets one up each time
const TAGS = new Intl.Collator(undefined, { numeric: true });

/// Column header: the key without upstream's leading dot for computed values (`.dur`).
export function tagLabel(k) {
  const names = {
    ".dur": "duration", ".q": "kbps", ".vq": "video kbps", ".aq": "audio kbps", ".tn": "#", tn: "#",
    ".bprs": "bits", ".hz": "Hz", chs: "channels", ac: "audio codec", vc: "video codec", fmt: "format",
    res: "resolution", ".resw": "width", ".resh": "height", ".fps": "fps", pixfmt: "pixel format",
    tdate: "recorded",
  };
  return names[k] || k.replace(/^\./, "");
}

/// A tag value as shown: durations as m:ss (h:mm:ss), the rest as given.
export function tagText(k, v) {
  if (v == null || v === "") return "";
  if (k === ".dur") {
    const s = Math.round(Number(v));
    if (!isFinite(s)) return String(v);
    const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), x = String(s % 60).padStart(2, "0");
    return h ? `${h}:${String(m).padStart(2, "0")}:${x}` : `${m}:${x}`;
  }
  return String(v);
}

/// Compare two entries on tag `k`: numbers as numbers, text naturally; missing values last.
export function tagCompare(a, b, k) {
  const x = a.tags?.[k], y = b.tags?.[k];
  const ex = x == null || x === "", ey = y == null || y === "";
  if (ex || ey) return ex === ey ? 0 : ex ? 1 : -1;
  const nx = Number(x), ny = Number(y);
  if (isFinite(nx) && isFinite(ny)) return nx - ny;
  return TAGS.compare(String(x), String(y));
}

// Never a column: a folder's item count (shown in the size column).
export const NOT_COLUMNS = [".files"];
// Hidden until shown with "+N" (upstream `--mth` default `.vq,.aq,vc,ac,fmt,res,.fps`, plus
// the technical keys this server also sends: width/height duplicate `res`).
const DEFAULT_HIDDEN = [".vq", ".aq", "vc", "ac", "fmt", "res", ".fps", ".bprs", ".hz", "chs", ".resw", ".resh", "pixfmt", "tdate"];

export function hiddenCols() {
  try {
    const v = JSON.parse(localStorage.getItem(HIDE_KEY));
    return Array.isArray(v) ? v.filter((x) => typeof x === "string") : DEFAULT_HIDDEN;
  } catch {
    return DEFAULT_HIDDEN;
  }
}

export function saveHiddenCols(list) {
  try {
    localStorage.setItem(HIDE_KEY, JSON.stringify(list)); // [] = all shown, kept as a choice
  } catch {}
}

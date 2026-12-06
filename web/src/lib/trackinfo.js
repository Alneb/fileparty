// The player's clipboard texts (upstream's "/np" buttons: wt_npirc, wt_m3ua): what is playing
// as one line, and the track as an m3u8 playlist entry. test/afx-test.mjs checks them.

const mss = (s) => {
  s = Math.max(0, Math.floor(s || 0));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
};

/// "Artist – Title" from the index's tags, as complete as they allow; the file name without them.
export function trackLabel(e) {
  const t = e?.tags || {};
  if (t.artist && t.title) return `${t.artist} – ${t.title}`;
  if (t.title) return t.title;
  if (t.artist) return `${t.artist} – ${e.name}`;
  return e?.name || "";
}

/// "np: Artist – Title (Album) [1:23/4:56]": what is playing, for a chat.
export function nowPlayingText(e, time, dur) {
  const album = e?.tags?.album ? ` (${e.tags.album})` : "";
  const d = dur || +(e?.tags?.[".dur"] || 0);
  return `np: ${trackLabel(e)}${album} [${mss(time)}/${d ? mss(d) : "?"}]`;
}

/// A one-track m3u8 playlist: `#EXTINF:<seconds>,<label>` then the address. A label cannot
/// hold a line break (it would end the entry), so any is turned into a space.
export function m3uText(e, href, dur) {
  const d = Math.round(dur || +(e?.tags?.[".dur"] || 0)) || -1; // -1: unknown, by the format
  const label = trackLabel(e).replace(/[\r\n]+/g, " ");
  return `#EXTM3U\n#EXTINF:${d},${label}\n${href}\n`;
}

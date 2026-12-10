// "At the end of the folder, go on to the next folder" (upstream's player mode `ml_pmode`
// "next folder"): the music player's REPEAT.folder asks here for the tracks to play after a
// folder runs out.
//
// The walk is the tree in reading order (pre-order, folders sorted by name the way a person
// numbers them: "2" before "10"): a folder's own subfolders first, then its next sibling, then
// the parent's next sibling and so on up. That is "the next album": Artist/Album 1 → Artist/Album 2
// → Artist 2/Album 1. Folders without audio are passed through (their subfolders still count).
//
// Bounded: at most MAX_LISTINGS listings per walk, so a huge tree with no more music, or a slow
// server, ends the walk instead of hammering it. A listing that fails (403, gone) counts as an
// empty folder. `ls(vpath)` is injected so the walk can be tested without a server; it returns
// `{ dirs, files }` of entries as api.js `list()` makes them (no import of api.js here: it reads
// the page's location when loaded, which plain node has not got).

export const MAX_LISTINGS = 60;

const byName = (a, b) => a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" });
const trim = (v) => (v.length > 1 ? v.replace(/\/+$/, "") : v);
/// The same as api.js `parentVpath`.
const parentVpath = (v) => {
  const i = v.lastIndexOf("/");
  return i <= 0 ? "/" : v.slice(0, i);
};

/// The audio files of the first folder after `from` (a folder vpath) that has any, sorted by
/// name; [] when the walk reaches the end of `top` (the highest folder it may climb to, "/" by
/// default) or its listing budget. `isCancelled()` stops it early (the user started something
/// else meanwhile).
export async function nextFolderTracks(from, ls, { top = "/", isCancelled = () => false } = {}) {
  const cache = new Map();
  let budget = MAX_LISTINGS;
  const listing = async (v) => {
    if (cache.has(v)) return cache.get(v);
    if (budget-- <= 0) return null;
    let r;
    try {
      const l = await ls(v);
      r = { dirs: l.dirs.filter((d) => !d.name.startsWith(".")).sort(byName), files: l.files };
    } catch {
      r = { dirs: [], files: [] };
    }
    cache.set(v, r);
    return r;
  };
  const root = trim(top);
  let cur = trim(from);
  let descend = true; // look inside `cur` first (false: its subtree is done)
  for (;;) {
    if (isCancelled()) return [];
    let next = null;
    if (descend) {
      const l = await listing(cur);
      if (!l) return [];
      next = l.dirs[0]?.vpath ?? null;
    }
    // no (more) subfolders: the next sibling, climbing until one exists
    while (!next) {
      if (cur === root || cur === "/" || !cur.startsWith(root === "/" ? "/" : root + "/")) return [];
      const par = parentVpath(cur);
      const l = await listing(par);
      if (!l || isCancelled()) return [];
      const i = l.dirs.findIndex((d) => trim(d.vpath) === cur);
      next = i >= 0 ? (l.dirs[i + 1]?.vpath ?? null) : null;
      if (!next) cur = par;
    }
    cur = trim(next);
    descend = true;
    const l = await listing(cur);
    if (!l) return [];
    const tracks = l.files.filter((f) => f.kind === "audio").sort(byName);
    if (tracks.length) return tracks;
  }
}

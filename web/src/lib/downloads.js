// Words and numbers of the Downloads page: states, columns, sorting.
import { humanSize } from "./api.js";
import { fmtTs } from "./settings.svelte.js";

export const ACTIVE = ["queued", "downloading", "searching", "checking"];
const WORDS = {
  queued: "Waiting", downloading: "Downloading", searching: "Finding peers", checking: "Checking",
  paused: "Paused", seeding: "Seeding", done: "Done", failed: "Failed",
};
export const VIA = { aria2: "aria2", curl: "curl", qbittorrent: "qBittorrent" };

export const stateWord = (r) =>
  r.torrent?.moved ? "Finished, moved" :
  r.torrent?.stalled ? (r.state === "seeding" ? "Seeding, idle" : "Stalled") : (WORDS[r.state] ?? r.state);

/// The lists at the top.
export const GROUPS = [
  ["all", "All", () => true],
  ["down", "Downloading", (r) => ACTIVE.includes(r.state)],
  ["seeding", "Seeding", (r) => r.state === "seeding"],
  ["paused", "Paused", (r) => r.state === "paused"],
  ["moving", "Active now", (r) => r.speed > 0 || r.up > 0],
  ["done", "Finished", (r) => r.state === "done" || r.state === "seeding"],
  ["failed", "Failed", (r) => r.state === "failed"],
];

export const rate = (n) => (n > 0 ? humanSize(n) + "/s" : "");
export const pct = (r) => (r.state === "done" ? 100 : r.total ? Math.min(100, (100 * r.done) / r.total) : null);
export const pctWord = (p) => (p === null ? "" : (p < 100 && p > 0 ? (Math.floor(p * 10) / 10).toFixed(1) : Math.round(p)) + " %");
export const ratioWord = (n) => (n == null || n < 0 ? "" : n.toFixed(2));

export function span(s) {
  if (s == null || s < 0) return "";
  if (s < 90) return `${Math.round(s)} s`;
  if (s < 5400) return `${Math.round(s / 60)} min`;
  if (s < 172800) return `${(s / 3600).toFixed(1)} h`;
  return `${Math.round(s / 86400)} days`;
}
/// How long ago a unix time was.
export const ago = (ts) => (ts > 0 ? span(Math.max(0, Date.now() / 1000 - ts)) + " ago" : "");

// connected, and in brackets everyone there is
const swarm = (n, all) => (all > n ? `${n} (${all})` : `${n}`);

/// The site a link is from, without `www.`.
export const site = (r) => (r.from ? (r.from.split("://")[1] ?? r.from).split("/")[0].replace(/^www\./, "") : "");
export const KIND = { file: "Links", torrent: "Torrents" };

/// Columns beside the name: [key, heading, shown at first, cell text, what it sorts by,
/// right-aligned, the only kind that has it]
const T = "torrent";
export const COLUMNS = [
  ["size", "Size", true, (r) => humanSize(r.total ?? r.done), (r) => r.total ?? r.done, true],
  ["progress", "Progress", true, (r) => pctWord(pct(r)), (r) => pct(r) ?? -1],
  ["state", "Status", true, stateWord, stateWord],
  ["down", "Down", true, (r) => rate(r.speed), (r) => r.speed, true],
  ["eta", "Time left", true, (r) => (r.eta == null ? "" : span(r.eta)), (r) => r.eta ?? Infinity, true],
  ["up", "Up", true, (r) => rate(r.up), (r) => r.up, true, T],
  ["seeds", "Seeds", true, (r) => (r.torrent ? swarm(r.torrent.seeds, r.torrent.seeds_all) : ""), (r) => r.torrent?.seeds ?? -1, true, T],
  ["peers", "Peers", true, (r) => (r.torrent ? swarm(r.torrent.leechs, r.torrent.leechs_all) : ""), (r) => r.torrent?.leechs ?? -1, true, T],
  ["ratio", "Ratio", true, (r) => ratioWord(r.torrent?.ratio), (r) => r.torrent?.ratio ?? -1, true, T],
  ["category", "Category", true, (r) => r.torrent?.category ?? "", (r) => r.torrent?.category ?? "", false, T],
  ["site", "From", true, site, site, false, "file"],
  ["added", "Added", true, (r) => fmtTs(r.added), (r) => r.added],
  ["finished", "Finished", false, (r) => (r.finished ? fmtTs(r.finished) : ""), (r) => r.finished ?? 0],
  ["dir", "Folder", false, (r) => r.dir ?? "", (r) => r.dir ?? ""],
  ["via", "With", false, (r) => VIA[r.engine], (r) => r.engine],
  ["owner", "For", false, (r) => r.owner ?? "", (r) => r.owner ?? ""],
  ["tags", "Tags", false, (r) => r.torrent?.tags.join(", ") ?? "", (r) => r.torrent?.tags.join() ?? "", false, T],
  ["downloaded", "Downloaded", false, (r) => humanSize(r.torrent?.downloaded ?? r.done), (r) => r.torrent?.downloaded ?? r.done, true],
  ["uploaded", "Uploaded", false, (r) => (r.torrent ? humanSize(r.torrent.uploaded) : ""), (r) => r.torrent?.uploaded ?? -1, true, T],
  ["availability", "Copies", false, (r) => (r.torrent?.availability > 0 ? r.torrent.availability.toFixed(2) : ""), (r) => r.torrent?.availability ?? -1, true, T],
  ["queue", "Queue", false, (r) => r.torrent?.queue || "", (r) => r.torrent?.queue || Infinity, true, T],
  ["seedtime", "Seeded for", false, (r) => (r.torrent?.seeding_time ? span(r.torrent.seeding_time) : ""), (r) => r.torrent?.seeding_time ?? 0, true, T],
  ["active", "Last active", false, (r) => (r.torrent ? ago(r.torrent.last_activity) : ""), (r) => r.torrent?.last_activity ?? 0, false, T],
  ["tracker", "Tracker", false, (r) => r.torrent?.tracker ?? "", (r) => r.torrent?.tracker ?? "", false, T],
].map(([key, head, on, text, by, right, only]) => ({ key, head, on, text, by, right, only }));

const compare = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" }).compare;
export function sorted(rows, key, desc) {
  const by = key === "name" ? (r) => r.title : COLUMNS.find((c) => c.key === key)?.by;
  if (!by) return rows;
  const s = rows.toSorted((a, b) => {
    const [x, y] = [by(a), by(b)];
    return typeof x === "string" ? compare(x, y) : x === y ? 0 : x < y ? -1 : 1;
  });
  return desc ? s.reverse() : s;
}

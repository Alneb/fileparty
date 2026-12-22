// Unit tests for src/lib/nextfolder.js (the player's "go on to the next folder"), plain node.
import { nextFolderTracks, MAX_LISTINGS } from "../src/lib/nextfolder.js";
let fails = 0;
const eq = (name, got, want) => {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) fails++;
  console.log(`  ${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : `\n       got  ${JSON.stringify(got)}\n       want ${JSON.stringify(want)}`}`);
};
// A tree as { "/vpath": ["sub/", "track.mp3", ...] }; a missing key is a folder that will not list.
function server(tree) {
  const calls = [];
  const kind = (n) => (/\.(mp3|flac|wav)$/.test(n) ? "audio" : "file");
  const ls = async (v) => {
    calls.push(v);
    if (!(v in tree)) throw new Error("403");
    const j = (n) => (v === "/" ? "" : v) + "/" + n.replace(/\/$/, "");
    return {
      dirs: tree[v].filter((n) => n.endsWith("/")).map((n) => ({ name: n.slice(0, -1), vpath: j(n), isDir: true })),
      files: tree[v].filter((n) => !n.endsWith("/")).map((n) => ({ name: n, vpath: j(n), kind: kind(n) })),
    };
  };
  return { ls, calls };
}
const names = (t) => t.map((x) => x.vpath);

const music = {
  "/m": ["B/", "A/"],
  "/m/A": ["10 Album/", "2 Album/", "cover.jpg"],
  "/m/A/2 Album": ["2 b.mp3", "1 a.mp3"],
  "/m/A/10 Album": ["x.flac", "cd2/"],
  "/m/A/10 Album/cd2": ["y.flac"],
  "/m/B": ["notes.txt", "Live/"],
  "/m/B/Live": ["z.wav"],
};
{
  const { ls } = server(music);
  eq("next sibling album, numbers in human order", names(await nextFolderTracks("/m/A/2 Album", ls)), ["/m/A/10 Album/x.flac"]);
  eq("a folder's own subfolder comes before its next sibling", names(await nextFolderTracks("/m/A/10 Album", ls)), ["/m/A/10 Album/cd2/y.flac"]);
  eq("climbs to the parent's next sibling, through a folder without music", names(await nextFolderTracks("/m/A/10 Album/cd2", ls)), ["/m/B/Live/z.wav"]);
  eq("tracks sorted by name", names(await nextFolderTracks("/m/A", ls)), ["/m/A/2 Album/1 a.mp3", "/m/A/2 Album/2 b.mp3"]);
  eq("the end of the tree: nothing", names(await nextFolderTracks("/m/B/Live", ls)), []);
  eq("never above `top`", names(await nextFolderTracks("/m/A/10 Album/cd2", ls, { top: "/m/A" })), []);
  eq("a trailing slash on the start is fine", names(await nextFolderTracks("/m/A/2 Album/", ls)), ["/m/A/10 Album/x.flac"]);
}
{
  const { ls } = server({ "/m": ["a/", "b/", "c/"], "/m/a": [], "/m/c": ["s.mp3"] });
  eq("a folder that will not list is passed over", names(await nextFolderTracks("/m/a", ls)), ["/m/c/s.mp3"]);
}
{
  const tree = { "/m": [] };
  for (let i = 0; i < 200; i++) { tree["/m"].push(`d${i}/`); tree[`/m/d${i}`] = ["x.txt"]; }
  tree["/m/d199"] = ["late.mp3"];
  const { ls, calls } = server(tree);
  eq("a long walk without music stops at the listing budget", names(await nextFolderTracks("/m/d0", ls)), []);
  eq("…after at most MAX_LISTINGS listings", calls.length <= MAX_LISTINGS, true);
}
{
  const { ls } = server(music);
  let n = 0;
  eq("cancelled: stops", names(await nextFolderTracks("/m/A/2 Album", ls, { isCancelled: () => n++ > 0 })), []);
}
console.log(fails ? `${fails} FAILED` : "all passed");
process.exit(fails ? 1 : 0);

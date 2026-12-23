// Unit tests for src/lib/rename.js (batch rename plans), run with plain node.
import { plan, steps, fromPattern, windowsSafe, loadPresets, savePreset, deletePreset } from "../src/lib/rename.js";
let fails = 0;
const eq = (name, got, want) => {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) fails++;
  console.log(`  ${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : `\n       got  ${JSON.stringify(got)}\n       want ${JSON.stringify(want)}`}`);
};
const f = (name, tags = {}) => ({ name, tags, isDir: false });
const songs = [f("a.flac", { tn: 3, title: "Song", artist: "X" }), f("b.flac", { title: "Other" })];

eq("regex with capture groups", plan([f("IMG_0001.JPG"), f("IMG_0002.JPG")], { mode: "regex", find: "^img_(\\d+)\\.jpg$", replace: "photo-$1.jpg" }).map((r) => r.to), ["photo-0001.jpg", "photo-0002.jpg"]);
eq("regex respects match case", plan([f("Ab.txt")], { mode: "regex", find: "a", replace: "z", matchCase: true }).map((r) => r.to), ["Ab.txt"]);
eq("bad regex is an error, nothing renamed", plan([f("a")], { mode: "regex", find: "(", replace: "" })[0].error.startsWith("bad regex"), true);
eq("pattern keeps the extension", plan(songs, { mode: "pattern", pattern: "[(tn). ](title)" }).map((r) => r.to), ["3. Song.flac", "Other.flac"]);
eq("optional block dropped when its tag is empty", fromPattern("[(artist) - ](title)", songs[1], 2, 1), "Other");
eq("(n) is zero-padded to the count", plan(Array.from({ length: 12 }, (_, i) => f(`x${i}.txt`)), { mode: "pattern", pattern: "(n)" })[0].to, "01.txt");
eq("(ext) in the pattern replaces the automatic one", plan([f("a.JPG")], { mode: "pattern", pattern: "(name).(ext)" })[0].to, "a.JPG");
eq("windows-safe", windowsSafe('a:b?c. '), "a_b_c");
eq("clash inside the batch", plan([f("a.txt"), f("b.txt")], { mode: "pattern", pattern: "same" }).map((r) => r.error), ["same name as another", "same name as another"]);
eq("slash refused", plan([f("a")], { mode: "regex", find: "a", replace: "x/y" })[0].error, "contains /");
// the order: run it on a set of names, as the server would (a name in use is refused)
const run = (pairs, others = []) => {
  const at = Object.fromEntries(pairs.map(([a]) => [a, a]));
  for (const { key, to } of steps(pairs.map(([a, to]) => ({ key: a, at: a, to })))) {
    if (others.includes(to) || Object.values(at).includes(to)) return `${to} is taken`;
    at[key] = to;
  }
  return at;
};
eq("a chain is renamed from its end", run([["1", "2"], ["2", "3"], ["3", "4"]]), { 1: "2", 2: "3", 3: "4" });
eq("two that swap names", run([["a", "b"], ["b", "a"]]), { a: "b", b: "a" });
eq("a ring, a chain into nothing and an untouched one", run([["x", "y"], ["y", "z"], ["z", "x"], ["p", "q"], ["n", "n"]]), { x: "y", y: "z", z: "x", p: "q", n: "n" });
eq("nothing to do", steps([{ key: "a", at: "a", to: "a" }]), []);
// presets, on an in-memory stand-in for localStorage
const mem = () => { const m = new Map(); return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, String(v)) }; };
const st = mem();
savePreset(" tracks ", { mode: "pattern", pattern: "[(tn). ](title)", winSafe: true, extra: 1 }, st);
savePreset("photos", { mode: "regex", find: "^IMG_", replace: "", matchCase: false }, st);
eq("presets: saved, trimmed, sorted, only known fields", loadPresets(st), [
  { name: "photos", mode: "regex", find: "^IMG_", replace: "", pattern: undefined, matchCase: false, winSafe: undefined },
  { name: "tracks", mode: "pattern", find: undefined, replace: undefined, pattern: "[(tn). ](title)", matchCase: undefined, winSafe: true },
].map((p) => JSON.parse(JSON.stringify(p))));
savePreset("photos", { mode: "regex", find: "^DSC_", replace: "x" }, st);
eq("presets: one per name, saving again replaces", loadPresets(st).filter((p) => p.name === "photos").map((p) => p.find), ["^DSC_"]);
deletePreset("tracks", st);
eq("presets: delete", loadPresets(st).map((p) => p.name), ["photos"]);
const broken = mem(); broken.setItem("cpp-rename-presets", "{not json");
eq("presets: unreadable storage is an empty list", loadPresets(broken), []);
console.log(fails ? `${fails} failed` : "all passed");
process.exit(fails ? 1 : 0);

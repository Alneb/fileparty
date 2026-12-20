// hashroute.js: names with `?`, `#`, `&`, `%`, spaces and non-ASCII survive the hash both ways,
// and old unencoded links still open (session 006: "Why?" opened "Why", "100%" blanked the app).
// Run: node test/hashroute-test.mjs
import { hashOf, parseHash } from "../src/lib/hashroute.js";

let pass = 0, fail = 0;
const eq = (name, got, want) => {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  ok ? pass++ : fail++;
  console.log(`  ${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : ` — got ${JSON.stringify(got)}, want ${JSON.stringify(want)}`}`);
};

for (const v of ["/", "/Why?/", "/100%/", "/a#b.mp4", "/Q&A/x y.mkv", "/ä ö/", "/a%20b/"])
  eq(`round trip ${v}`, parseHash(hashOf(v)), { vpath: v, query: "" });
eq("a ? in a name is encoded", hashOf("/Why?/"), "#/Why%3F/");
eq("the query after the path", parseHash(hashOf("/x/") + "?pw=hunter2"), { vpath: "/x/", query: "pw=hunter2" });
eq("an old raw link with %", parseHash("#/old/100%/"), { vpath: "/old/100%/", query: "" });
eq("an old raw link with a space", parseHash("#/a b/"), { vpath: "/a b/", query: "" });

console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);

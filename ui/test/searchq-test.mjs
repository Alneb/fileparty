// Unit tests for src/lib/searchq.js (search form → query), run with plain node.
import { formQuery, words } from "../src/lib/searchq.js";
let fails = 0;
const eq = (name, got, want) => {
  const ok = got === want || JSON.stringify(got) === JSON.stringify(want);
  if (!ok) fails++;
  console.log(`  ${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : `\n       got  ${JSON.stringify(got)}\n       want ${JSON.stringify(want)}`}`);
};
eq("empty form", formQuery({}), "");
eq("size range", formQuery({ szl: "5", szu: "10.5" }), "size >= 5 and size <= 10.5");
eq("dates", formQuery({ dtl: "2024-01-01", utu: "2024-02-01T10:00" }), 'date >= "2024-01-01" and up_at <= "2024-02-01 10:00"');
eq("name words, negation, anchors", formQuery({ name: 'foo -bar ^start end$ "two words"' }),
  'name like "*foo*" and not name like "*bar*" and name like "start*" and name like "*end" and name like "*two words*"');
eq("tags", formQuery({ tags: "nhato" }), 'tags like "*nhato*"');
eq("advanced terms", formQuery({ adv: ".dur>300 artist=nhato" }), '.dur > "300" and artist = "nhato"');
eq("quotes escaped", formQuery({ path: 'a"b' }), 'path like "*a\\"b*"');
eq("words keeps quoted groups", words('a "b c" d'), ["a", "b c", "d"]);
console.log(fails ? `${fails} failed` : "all passed");
process.exit(fails ? 1 : 0);

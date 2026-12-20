// md.js: markdown from uploaders must not be able to run code in the app (session 006).
// Run: node test/md-test.mjs
import { renderMarkdown, safeUrl } from "../src/lib/md.js";

let fail = 0;
const check = (name, ok, got = "") => {
  console.log(`  ${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : " — " + got}`);
  if (!ok) fail++;
};
const live = (h) => /<(script|iframe|object|embed|svg|style)\b|<[a-z][^>]*\son\w+\s*=|href="\s*javascript:|src="\s*(javascript|data):/i.test(h);

const attacks = {
  "script tag": "<script>alert(1)</script>",
  "img onerror": '<img src=x onerror="alert(1)">',
  "inline html in a paragraph": "hello <b onmouseover=alert(1)>x</b>",
  "iframe": '<iframe src="https://evil"></iframe>',
  "svg onload": "<svg onload=alert(1)>",
  "javascript link": "[click](javascript:alert(1))",
  "tab-split scheme": "[click](java\tscript:alert(1))",
  "upper-case scheme": "[click](JAVASCRIPT:alert(1))",
  "data image": "![x](data:image/svg+xml;base64,PHN2Zz4=)",
  "autolink js": "<javascript:alert(1)>",
  "quote breakout in title": '[a](https://x "a\\" onclick=\\"alert(1))',
};
for (const [name, src] of Object.entries(attacks)) {
  const h = renderMarkdown(src);
  check(`inert: ${name}`, !live(h), h.trim());
}

const ok = renderMarkdown("# Smoke\n\n[docs](/files/docs/) [web](https://example.org) ![p](pic.png)\n\n`<b>`");
check("headings render", ok.includes("<h1>Smoke</h1>"), ok);
check("relative + https links kept", ok.includes('href="/files/docs/"') && ok.includes('href="https://example.org"'), ok);
check("relative image kept", ok.includes('src="pic.png"'), ok);
check("code spans escaped, not dropped", ok.includes("&lt;b&gt;"), ok);
check("safeUrl", safeUrl("#x") && safeUrl("a/b") && safeUrl("mailto:a@b") && !safeUrl("vbscript:x") && !safeUrl(" javascript:x"));

console.log(fail ? `\n${fail} failed` : "\nall passed");
process.exit(fail ? 1 : 0);

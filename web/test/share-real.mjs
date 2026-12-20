// Browser test for shares, driven against a REAL server (fileparty).
//
// Covers what the Rust tests cannot: the Svelte app inside a share — listing,
// search (server-side, in share space), and unlocking a password share — with
// any console error or page exception failing the run.
//
// Run: a server with `shr: /share`, an account `al:alpw` with rwmd on the
// volume holding `docs/` (a.txt, sub/c.txt), and the built UI at /ui (h: *);
//   node test/share-real.mjs [http://127.0.0.1:3999]

import { chromium } from "playwright-core";
import { homedir } from "node:os";
import { existsSync, readdirSync } from "node:fs";

const BASE = process.argv[2] || "http://127.0.0.1:3999";
const pw = homedir() + "/.cache/ms-playwright";
const shell = existsSync(pw)
  ? readdirSync(pw)
      .filter((d) => d.startsWith("chromium_headless_shell-"))
      .map((d) => `${pw}/${d}/chrome-headless-shell-linux64/chrome-headless-shell`)
      .find(existsSync)
  : null;
const exe = [shell, "/usr/bin/chromium-browser", "/usr/bin/chromium"].find((p) => p && existsSync(p));
if (!exe) { console.error("no chromium found"); process.exit(2); }

let pass = 0, fail = 0;
const check = (name, ok, detail = "") => {
  if (ok) { pass++; console.log(`  ok   ${name}`); }
  else { fail++; console.log(`  FAIL ${name}${detail ? " — " + detail : ""}`); }
};

async function share(body) {
  const r = await fetch(`${BASE}/?share&pw=alpw`, {
    method: "POST",
    headers: { "Content-Type": "text/plain" },
    body: JSON.stringify(body),
  });
  const t = await r.text();
  if (r.status !== 201) throw new Error(`share create: ${r.status} ${t}`);
  return t.slice(15).trim();
}

const tag = Date.now().toString(36);
console.log("== creating shares");
const open = await share({ k: `box${tag}`, vp: ["/docs/"], perms: ["read", "write", "move", "delete"] });
const locked = await share({ k: `pw${tag}`, vp: ["/docs/"], perms: ["read"], pw: "sesame" });
check("share links point at the share", open.endsWith(`/share/box${tag}/`) && locked.endsWith(`/share/pw${tag}/`), `${open} ${locked}`);

const b = await chromium.launch({ executablePath: exe, args: ["--no-sandbox"] });
const ctx = await b.newContext();
const pg = await ctx.newPage();
const problems = [];
pg.on("console", (m) => {
  // the deliberate wrong password and the locked first load answer 401
  if (m.type() === "error" && !/401/.test(m.text())) problems.push("console: " + m.text().slice(0, 180));
});
pg.on("pageerror", (e) => problems.push("pageerror: " + String(e).slice(0, 180)));

console.log("== an open share, anonymous");
await pg.goto(`${BASE}/ui/#/share/box${tag}`);
await pg.waitForSelector(".card, .list tr", { timeout: 10000 });
const body = await pg.locator("body").innerText();
check("lists the shared folder", body.includes("a.txt") && body.includes("sub"), body.slice(0, 200));
check("nothing outside it", !body.includes("top.txt"));

console.log("== search inside the share (server-side)");
await pg.fill(".searchbox input", "c.txt");
await pg.press(".searchbox input", "Enter");
await pg.waitForSelector(".sr-list tr", { timeout: 10000 }).catch(() => {});
const rows = await pg.locator(".sr-list tbody tr").count();
const paths = rows ? await pg.locator(".sr-list tbody tr").allInnerTexts() : [];
check("finds c.txt", rows >= 1 && paths.some((p) => p.includes("c.txt")), JSON.stringify(paths));
check("hits are in share space", paths.every((p) => !p.includes("/docs/")), JSON.stringify(paths));

console.log("== a password share");
await pg.goto(`${BASE}/ui/#/share/pw${tag}`);
await pg.reload();
await pg.waitForSelector(".pw-card", { timeout: 10000 });
check("asks for the share password", true);
await pg.fill(".pw-card input[type=password]", "wrong");
await pg.click(".pw-card button[type=submit]");
await pg.waitForSelector(".pw-error", { timeout: 10000 }).catch(() => {});
check("a wrong password is refused", await pg.locator(".pw-error").count() > 0);
await pg.fill(".pw-card input[type=password]", "sesame");
await pg.click(".pw-card button[type=submit]");
await pg.waitForSelector(".card, .list tr", { timeout: 10000 }).catch(() => {});
const unlocked = await pg.locator("body").innerText();
check("the right one opens it", unlocked.includes("a.txt"), unlocked.slice(0, 200));

check("no console errors or page exceptions", problems.length === 0, problems.join(" | "));
await b.close();

console.log("== cleanup");
for (const k of [`box${tag}`, `pw${tag}`]) {
  const r = await fetch(`${BASE}/?eshare=rm&skey=${k}&pw=alpw`, { method: "POST" });
  check(`deleted ${k}`, r.status === 200, String(r.status));
}
console.log(`${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);

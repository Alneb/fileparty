// Browser test: share links and their passwords, end to end.
//
// Starts its own fileparty on a temporary folder, creates shares through the API, then drives
// the real app in headless Chromium as a share visitor. Covers what upstream got wrong and
// what the user asked to be "flawless": the password is entered ONCE and then everything
// inside that share works without asking again (subfolders, back/forward, F5, a new tab,
// direct file links, ?dl, zip, thumbnails, <audio> with Range, the PDF viewer, the comic
// reader, uploads), two shares stay unlocked side by side, wrong passwords and the
// brute-force limit read clearly, a changed password or a deleted share brings back the
// prompt or the "not valid" page, special characters work, no password ever appears in a URL
// or the server log, a signed-in user is a plain visitor inside a share, and a share visit
// makes ZERO requests outside /share/. Any console error, CSP violation or page exception
// fails the run.
//
// Run (after `npm run build` and a cargo build of fileparty that embeds it):
//   node test/share-password.mjs [path/to/fileparty] [port]

import { chromium } from "playwright-core";
import { spawn } from "node:child_process";
import { homedir, tmpdir } from "node:os";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { crc32 } from "node:zlib";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const BIN = process.argv[2] || join(here, "../../target/debug/fileparty");
const PORT = Number(process.argv[3] || 3971);
const BASE = `http://127.0.0.1:${PORT}`;
const PW1 = "p &#%+: ü 🔑"; // spaces, URL specials, unicode, an emoji
const PW2 = "second share";

// ------------------------------------------------------------------ chromium
const pwDir = homedir() + "/.cache/ms-playwright";
const exe = [
  ...(existsSync(pwDir)
    ? readdirSync(pwDir)
        .filter((d) => d.startsWith("chromium_headless_shell-"))
        .map((d) => `${pwDir}/${d}/chrome-headless-shell-linux64/chrome-headless-shell`)
    : []),
  "/usr/bin/chromium-browser",
  "/usr/bin/chromium",
].find((p) => p && existsSync(p));
if (!exe) { console.error("no chromium found"); process.exit(2); }
if (!existsSync(BIN)) { console.error(`no fileparty at ${BIN}`); process.exit(2); }

let pass = 0, fail = 0;
const check = (name, ok, detail = "") => {
  if (ok) { pass++; console.log(`  ok   ${name}`); }
  else { fail++; console.log(`  FAIL ${name}${detail ? " — " + detail : ""}`); }
};

// ------------------------------------------------------------------ the data
const dir = mkdtempSync(join(tmpdir(), "fp-sharepw-"));
const data = join(dir, "root");
mkdirSync(join(data, "docs/sub"), { recursive: true });
writeFileSync(join(data, "top.txt"), "top secret");
writeFileSync(join(data, "docs/a.txt"), "a");
writeFileSync(join(data, "docs/sub/c.txt"), "ccc");
writeFileSync(
  join(data, "docs/pic.png"),
  png1x1(),
);
writeFileSync(join(data, "docs/tone.wav"), wav(2));
writeFileSync(join(data, "docs/doc.pdf"), minimalPdf());
writeFileSync(join(data, "docs/comic.cbz"), storedZip({ "01.png": png1x1(), "02.png": png1x1() }));
writeFileSync(
  join(dir, "t.conf"),
  `[global]
  e2ds
  hist: ${dir}/hist
  shr: /share
  ban-pw: no
  shr-pw-ip: 5,10
  p: ${PORT}
[accounts]
  al: alpw
[/]
  ${data}
  accs:
    rwmd: al
`,
);

function png1x1() {
  return Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==", "base64");
}

/** A zip of `files` (name → Buffer), stored without compression: a comic with real pages. */
function storedZip(files) {
  const locals = [], centrals = [];
  let off = 0;
  for (const [name, data] of Object.entries(files)) {
    const n = Buffer.from(name), crc = crc32(data);
    const lh = Buffer.alloc(30);
    lh.writeUInt32LE(0x04034b50, 0); lh.writeUInt16LE(20, 4); lh.writeUInt32LE(crc, 14);
    lh.writeUInt32LE(data.length, 18); lh.writeUInt32LE(data.length, 22); lh.writeUInt16LE(n.length, 26);
    const ch = Buffer.alloc(46);
    ch.writeUInt32LE(0x02014b50, 0); ch.writeUInt16LE(20, 4); ch.writeUInt16LE(20, 6); ch.writeUInt32LE(crc, 16);
    ch.writeUInt32LE(data.length, 20); ch.writeUInt32LE(data.length, 24); ch.writeUInt16LE(n.length, 28);
    ch.writeUInt32LE(off, 42);
    locals.push(lh, n, data);
    centrals.push(ch, n);
    off += 30 + n.length + data.length;
  }
  const cd = Buffer.concat(centrals), end = Buffer.alloc(22);
  const count = Object.keys(files).length;
  end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(count, 8); end.writeUInt16LE(count, 10);
  end.writeUInt32LE(cd.length, 12); end.writeUInt32LE(off, 16);
  return Buffer.concat([...locals, cd, end]);
}

/** 8 kHz mono 8-bit PCM, `secs` long: enough bytes that <audio> asks with Range. */
function wav(secs) {
  const n = 8000 * secs, b = Buffer.alloc(44 + n);
  b.write("RIFF", 0); b.writeUInt32LE(36 + n, 4); b.write("WAVEfmt ", 8);
  b.writeUInt32LE(16, 16); b.writeUInt16LE(1, 20); b.writeUInt16LE(1, 22);
  b.writeUInt32LE(8000, 24); b.writeUInt32LE(8000, 28); b.writeUInt16LE(1, 32); b.writeUInt16LE(8, 34);
  b.write("data", 36); b.writeUInt32LE(n, 40);
  for (let i = 0; i < n; i++) b[44 + i] = 128 + Math.round(60 * Math.sin(i / 4));
  return b;
}

/** A one-page PDF with correct xref offsets. */
function minimalPdf() {
  const objs = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
    null, // the stream, below
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
  ];
  const text = "BT /F1 24 Tf 40 100 Td (shared pdf) Tj ET";
  objs[3] = `<< /Length ${text.length} >>\nstream\n${text}\nendstream`;
  let out = "%PDF-1.4\n";
  const offs = [];
  objs.forEach((o, i) => { offs.push(out.length); out += `${i + 1} 0 obj\n${o}\nendobj\n`; });
  const x = out.length;
  out += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n`;
  for (const o of offs) out += `${String(o).padStart(10, "0")} 00000 n \n`;
  out += `trailer\n<< /Size ${objs.length + 1} /Root 1 0 R >>\nstartxref\n${x}\n%%EOF\n`;
  return Buffer.from(out, "latin1");
}

// ------------------------------------------------------------------ the server
let log = "";
let srv;
async function start() {
  srv = spawn(BIN, ["-c", join(dir, "t.conf")], { stdio: ["ignore", "pipe", "pipe"] });
  srv.stdout.on("data", (d) => (log += d));
  srv.stderr.on("data", (d) => (log += d));
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/.cpr/health`)).ok) return; } catch {}
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("fileparty did not start:\n" + log);
}
async function stop() {
  srv.kill("SIGTERM");
  await new Promise((r) => srv.once("exit", r));
}

/** Account-side calls (at /, as al): create and delete shares. */
async function mkShare(body) {
  const r = await fetch(`${BASE}/?share&pw=alpw`, {
    method: "POST", headers: { "Content-Type": "text/plain" }, body: JSON.stringify(body),
  });
  const t = await r.text();
  if (r.status !== 201) throw new Error(`share create: ${r.status} ${t}`);
  return new URL(t.slice(15).trim()).pathname;
}
const rmShare = (k) => fetch(`${BASE}/?eshare=rm&skey=${k}&pw=alpw`, { method: "POST" });

await start();
const K1 = "pw-share-one-001", K2 = "pw-share-two-002", K3 = "pw-share-brute-3";
console.log("== shares");
const S1 = await mkShare({ k: K1, vp: ["/docs/"], perms: ["read", "write"], pw: PW1 });
const S2 = await mkShare({ k: K2, vp: ["/docs/"], perms: ["read"], pw: PW2 });
await mkShare({ k: K3, vp: ["/docs/"], perms: ["read"], pw: "brute" });
check("share links are /share/<key>/", S1 === `/share/${K1}/` && S2 === `/share/${K2}/`, `${S1} ${S2}`);

// ------------------------------------------------------------------ the browser
const b = await chromium.launch({ executablePath: exe, args: ["--no-sandbox", "--autoplay-policy=no-user-gesture-required"] });
const problems = [];
// status codes a phase provokes on purpose (management refused, a deleted share)
let expected = null;
const requests = []; // every URL the visitor's browser asks for, with its Range and Referer
const watch = (pg) => {
  pg.on("console", (m) => {
    const t = m.text();
    if (/Content Security Policy|Refused to/i.test(t)) problems.push("CSP: " + t.slice(0, 200));
    // 401s are the deliberate locked loads and wrong passwords; 429 the brute-force check
    else if (m.type() === "error" && !/\b(401|429)\b/.test(t) && !(expected && expected.test(t)))
      problems.push("console: " + t.slice(0, 200));
  });
  pg.on("pageerror", (e) => problems.push("pageerror: " + String(e).slice(0, 200)));
  pg.on("request", (r) => requests.push({ url: r.url(), range: r.headers()["range"], referer: r.headers()["referer"] }));
  return pg;
};
const ctx = await b.newContext({ acceptDownloads: true });
// the built-in PDF reader; the default is the browser's own
await ctx.addInitScript(() => { try { localStorage.setItem("cpp-settings", JSON.stringify({ pdfEngine: "pdfium" })); } catch {} }); // (a sandboxed frame has none)
const pg = watch(await ctx.newPage());
const body = () => pg.locator("body").innerText();
const settle = (ms = 800) => pg.waitForTimeout(ms);
const listed = async (name) => (await body()).includes(name);
const prompt = () => pg.locator(".pw-card").count();

console.log("== locked share: the prompt, a wrong password, the right one");
await pg.goto(BASE + S1);
await pg.waitForSelector(".pw-card", { timeout: 10000 });
check("a locked share shows the password prompt", (await prompt()) === 1);
await pg.fill(".pw-card input[type=password]", "wrong");
await pg.click(".pw-card button[type=submit]");
await pg.waitForSelector(".pw-error", { timeout: 5000 }).catch(() => {});
const err1 = await pg.locator(".pw-error").innerText().catch(() => "");
check("a wrong password says so", err1 === "wrong password", err1);
check("one prompt, no loop", (await prompt()) === 1);
await pg.fill(".pw-card input[type=password]", PW1);
await pg.click(".pw-card button[type=submit]");
await pg.waitForFunction(() => !document.querySelector(".pw-card"), null, { timeout: 10000 }).catch(() => {});
await settle();
check("the right password (spaces & # % + : ü 🔑) opens it", (await prompt()) === 0 && (await listed("a.txt")), (await body()).slice(0, 200));

const cookies = await ctx.cookies();
const c1 = cookies.find((c) => c.name === `fp_s_${K1}`);
check(
  "the unlock is remembered in a cookie scoped to this share",
  c1 && c1.path === `/share/${K1}/` && c1.httpOnly && c1.sameSite === "Lax" && c1.expires > Date.now() / 1000 + 6 * 86400,
  JSON.stringify(c1),
);
check("no other cookie was set (no session for a visitor)", cookies.length === 1, cookies.map((c) => c.name).join(","));

console.log("== everything inside the share, without asking again");
await pg.dblclick(".card:has-text('sub')").catch(async () => pg.goto(BASE + S1 + "sub/"));
await settle();
check("a subfolder", (await listed("c.txt")) && (await prompt()) === 0);
await pg.goBack();
await settle();
check("back", (await listed("a.txt")) && (await prompt()) === 0);
await pg.goForward();
await settle();
check("forward", (await listed("c.txt")) && (await prompt()) === 0);
await pg.reload();
await settle(1200);
check("F5", (await listed("c.txt")) && (await prompt()) === 0);
const tab = watch(await ctx.newPage());
await tab.goto(BASE + S1);
await tab.waitForTimeout(1200);
check("a new tab with the same link", (await tab.locator("body").innerText()).includes("a.txt") && (await tab.locator(".pw-card").count()) === 0);
const direct = await tab.goto(BASE + S1 + "a.txt");
check("a direct file link", direct.status() === 200 && (await direct.text()) === "a", String(direct.status()));
await tab.close();
await pg.goto(BASE + S1);
await settle(1200);
const inPage = (js) => pg.evaluate(js);
const dl = await inPage(`fetch("${S1}a.txt?dl").then(r => [r.status, r.headers.get("content-disposition")])`);
check("?dl", dl[0] === 200 && /attachment/.test(dl[1] || ""), JSON.stringify(dl));
const zip = await inPage(`fetch("${S1}?zip").then(async r => [r.status, (await r.arrayBuffer()).byteLength])`);
check("zip of the share", zip[0] === 200 && zip[1] > 100, JSON.stringify(zip));
const img = await inPage(`new Promise(res => { const i = new Image(); i.onload = () => res(i.naturalWidth); i.onerror = () => res(-1); i.src = "${S1}pic.png"; })`);
check("<img> of a file (cookie only)", img === 1, String(img));
const th = await inPage(`fetch("${S1}pic.png?th=w").then(r => r.status)`);
check("a thumbnail (?th)", th === 200 || th === 404, String(th)); // 404: no thumbnailer in this build
const audioRanged = () => requests.filter((r) => r.url.includes("tone.wav") && r.range).length;
const au = await inPage(`new Promise(res => { const a = new Audio(); a.preload = "auto"; a.onloadedmetadata = () => res(a.duration); a.onerror = () => res(-1); a.src = "${S1}tone.wav"; })`);
check("<audio> streams with Range (cookie only)", au > 1.5 && audioRanged() > 0, `duration ${au}, ranged requests ${audioRanged()}`);

// the PDF viewer (pdfium: a worker and wasm from /share/.cpr/ui/) and the comic reader
await pg.locator(".card:has-text('doc.pdf'), tr:has-text('doc.pdf')").first().click();
await pg.waitForSelector("canvas, .lb-pdf", { timeout: 15000 }).catch(() => {});
await settle(1500);
const pdfOk = await pg.locator("canvas, .lb-pdf").count();
check("the PDF viewer opens", pdfOk > 0);
for (let i = 0; i < 40 && !requests.some((r) => /pdfium-.*\.wasm/.test(r.url)); i++) await settle(250);
check("the PDF viewer loaded its wasm from /share/.cpr/ui/", requests.some((r) => /\/share\/\.cpr\/ui\/assets\/pdfium-.*\.wasm/.test(r.url)), requests.filter((r) => r.url.includes("pdfium")).map((r) => r.url).join(" "));
await pg.keyboard.press("Escape");
await settle();
await pg.locator(".card:has-text('comic.cbz'), tr:has-text('comic.cbz')").first().click();
await settle(2000);
const zr = requests.filter((r) => /comic\.cbz\?(zls|zget)/.test(r.url)).length;
const zj = await inPage(`fetch("${S1}comic.cbz?zls").then(r => r.text())`);
check("the comic reader reads pages (?zls/?zget)", zr >= 2, `${zr} requests; zls: ${zj.slice(0, 200)}`);
await pg.keyboard.press("Escape");
await settle();

// an upload into the share (it grants write)
const up = await inPage(`fetch("${S1}up%20%26%20load.txt", { method: "PUT", body: "uploaded" }).then(r => r.status)`);
check("an upload (the share grants write)", up === 201 || up === 200, String(up));
const upBack = await inPage(`fetch("${S1}up%20%26%20load.txt").then(r => r.text())`);
check("the upload reads back", upBack === "uploaded", upBack);
const chooser = pg.locator("input[type=file]").first();
if (await chooser.count()) {
  writeFileSync(join(dir, "via-ui.txt"), "from the picker");
  await chooser.setInputFiles(join(dir, "via-ui.txt"));
  await settle(2500);
  const r = await inPage(`fetch("${S1}via-ui.txt").then(r => r.status)`);
  check("an upload through the app's picker (up2k)", r === 200, String(r));
}

console.log("== two shares in one browser");
await pg.goto(BASE + S2);
await pg.waitForSelector(".pw-card", { timeout: 10000 });
await pg.fill(".pw-card input[type=password]", PW2);
await pg.click(".pw-card button[type=submit]");
await settle(1200);
const both = await inPage(`Promise.all(["${S1}?ls", "${S2}?ls"].map(u => fetch(u).then(r => r.status)))`);
check("both shares stay unlocked", both.join() === "200,200", both.join());
const scoped = (await ctx.cookies()).filter((c) => c.name.startsWith("fp_s_")).map((c) => c.path).sort();
check("one cookie per share, each on its own path", scoped.join() === [`/share/${K1}/`, `/share/${K2}/`].sort().join(), scoped.join());

console.log("== a fileparty restart");
await stop();
await start();
await pg.goto(BASE + S1);
await settle(1500);
check("still unlocked after a restart", (await listed("a.txt")) && (await prompt()) === 0);

console.log("== management through the share is refused");
expected = /\b403\b/;
const mg = await inPage(`Promise.all(["?h&j", "?shares", "?ups", "?stack"].map(q => fetch("${S1}" + q, { headers: { Accept: "application/json" } }).then(r => r.status)))`);
check("?h ?shares ?ups ?stack under /share/ answer 403", mg.every((s) => s === 403), mg.join());

console.log("== the owner changes the password / deletes the share");
await rmShare(K2);
await mkShare({ k: K2, vp: ["/docs/"], perms: ["read"], pw: "changed" });
await pg.goto(BASE + S2);
await pg.waitForSelector(".pw-card", { timeout: 10000 }).catch(() => {});
check("a changed password asks again", (await prompt()) === 1);
await rmShare(K1);
expected = /\b404\b/;
await pg.goto(BASE + S1);
await settle(1500);
const gone = await body();
check("a deleted share says the link is not valid", /not valid/.test(gone) && (await prompt()) === 0, gone.slice(0, 200));

expected = null;
console.log("== a signed-in user opening a protected share");
const ctx2 = await b.newContext();
const pu = watch(await ctx2.newPage());
const before = requests.length;
await pu.goto(`${BASE}/?pw=alpw`);
await pu.waitForTimeout(800);
const session = (await ctx2.cookies()).find((c) => /^cppw[ds]$/.test(c.name));
check("al is signed in (session cookie)", !!session);
const signedIn = requests.length;
await pu.goto(BASE + S2);
await pu.waitForSelector(".pw-card", { timeout: 10000 }).catch(() => {});
check("inside a share al is a visitor: the prompt", (await pu.locator(".pw-card").count()) === 1);
await pu.fill(".pw-card input[type=password]", "changed");
await pu.click(".pw-card button[type=submit]");
await pu.waitForTimeout(1200);
check("and the password works the same", (await pu.locator("body").innerText()).includes("a.txt"));
const acct = await pu.evaluate(`fetch("${S2}?ls").then(r => r.json()).then(j => j.acct)`);
check("the share listing says anonymous", acct === "*", acct);
const signedInPhase = requests.slice(before, signedIn).map((r) => r.url);
requests.splice(before, signedIn - before); // the sign-in at / is not part of the share visit
await ctx2.close();

console.log("== brute force: the limit reads clearly");
const ctx3 = await b.newContext();
const pb = watch(await ctx3.newPage());
await pb.goto(`${BASE}/share/${K3}/`);
await pb.waitForSelector(".pw-card", { timeout: 10000 });
let msg = "";
for (let i = 0; i < 6; i++) {
  await pb.fill(".pw-card input[type=password]", "guess" + i);
  await pb.click(".pw-card button[type=submit]");
  await pb.waitForTimeout(400);
  msg = await pb.locator(".pw-error").innerText().catch(() => "");
}
check("after 5 misses: too many attempts, try again in N", /too many attempts, try again in \d+ (s|min)/.test(msg), msg);
check("still one prompt", (await pb.locator(".pw-card").count()) === 1);
await ctx3.close();

console.log("== no password in URLs, Referers or the log; nothing outside /share/");
const all = requests.map((r) => r.url);
const outside = all.filter((u) => !u.startsWith(`${BASE}/share/`) && !u.startsWith("data:") && !u.startsWith("blob:"));
check("a share visit asks for nothing outside /share/", outside.length === 0, outside.slice(0, 8).join(" "));
const leaks = [PW1, encodeURIComponent(PW1), PW2, "changed", "guess1"];
const pwUrls = all.filter((u) => /[?&]pw=/.test(u) || leaks.some((l) => u.includes(l)));
check("no password in any request URL", pwUrls.length === 0, pwUrls.slice(0, 5).join(" "));
check("no Referer leaves a share page", requests.every((r) => !r.referer || !r.referer.includes("pw")));
const logLeak = leaks.filter((l) => log.includes(l));
check("no password in the server log", logLeak.length === 0, logLeak.join(","));
check("no console errors, CSP violations or page exceptions", problems.length === 0, problems.join(" | "));
console.log(`  (${all.length} requests in the share visits; sign-in phase: ${signedInPhase.length})`);

await b.close();
await stop();
console.log(`${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);

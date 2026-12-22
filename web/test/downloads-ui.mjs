// Browser test of the Downloads page: a pasted text is explained, a link and a curl command
// arrive in the chosen folder, a failure says why, pause/resume/remove, and torrents through a
// stand-in for qBittorrent. Needs aria2c and curl. Screenshots go to $SHOTS.
//
// Run: node test/downloads-ui.mjs [path/to/fileparty] [port]

import { chromium } from "playwright-core";
import { spawn } from "node:child_process";
import http from "node:http";
import { homedir, tmpdir } from "node:os";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const BIN = process.argv[2] || join(here, "../../target/debug/fileparty");
const PORT = Number(process.argv[3] || 3976);
const BASE = `http://127.0.0.1:${PORT}`;
const SHOTS = process.env.SHOTS || mkdtempSync(join(tmpdir(), "fp-shots-"));
mkdirSync(SHOTS, { recursive: true });
const pwDir = homedir() + "/.cache/ms-playwright";
const exe = [
  ...(existsSync(pwDir)
    ? readdirSync(pwDir)
        .filter((d) => d.startsWith("chromium_headless_shell-"))
        .map((d) => `${pwDir}/${d}/chrome-headless-shell-linux64/chrome-headless-shell`)
    : []),
  "/usr/bin/chromium",
].find((p) => p && existsSync(p));

let pass = 0, fail = 0;
const check = (name, ok, detail = "") => {
  if (ok) { pass++; console.log(`  ok   ${name}`); }
  else { fail++; console.log(`  FAIL ${name}${detail ? " — " + detail : ""}`); }
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---- a web server with files, and a qBittorrent (5: stop/start)
const MB = Buffer.alloc(1 << 20, "x");
const files = http.createServer(async (req, res) => {
  if (req.url === "/quick.bin") return res.end(MB);
  if (req.url === "/report") {
    if (!/token=1/.test(req.headers.cookie || "")) { res.statusCode = 403; return res.end(); }
    res.setHeader("Content-Disposition", 'attachment; filename="report 2024.pdf"');
    return res.end("pdf");
  }
  if (req.url === "/slow.iso") {
    const from = Number(/bytes=(\d+)/.exec(req.headers.range || "")?.[1] || 0);
    const total = 4 << 20;
    res.writeHead(from ? 206 : 200, {
      "Accept-Ranges": "bytes", "Content-Length": total - from,
      ...(from ? { "Content-Range": `bytes ${from}-${total - 1}/${total}` } : {}),
    });
    for (let i = from; i < total && !res.destroyed; i += 65536) {
      res.write(Buffer.alloc(Math.min(65536, total - i), "s"));
      await sleep(90);
    }
    return res.end();
  }
  res.statusCode = 404;
  res.end();
}).listen(0, "127.0.0.1");
let torrents = [
  { hash: "a".repeat(40), name: "Big Buck Bunny", size: 700 << 20, progress: 0.42, dlspeed: 3 << 20, upspeed: 120000, state: "downloading", eta: 130, added_on: 1700000000, completion_on: -1, content_path: "/data/Big Buck Bunny", save_path: "/data", num_seeds: 12, num_leechs: 3, tags: "" },
];
const qlog = [];
const qbit = http.createServer((req, res) => {
  let b = "";
  req.setEncoding("latin1").on("data", (c) => (b += c)).on("end", () => {
    const p = req.url.replace("/api/v2/", "");
    if (p !== "torrents/info") qlog.push(p + " " + b);
    if (p === "torrents/info") return res.end(JSON.stringify(torrents));
    if (p === "torrents/stop") torrents[0].state = "stoppedDL";
    else if (p === "torrents/start") torrents[0].state = "downloading";
    else if (p === "torrents/add") torrents.push({ ...torrents[0], hash: "b".repeat(40), name: "Sintel", progress: 0, dlspeed: 0, state: "metaDL", added_on: 1800000000, tags: "fileparty, fileparty:al" });
    else if (p === "torrents/delete") torrents = torrents.filter((t) => !b.includes(t.hash));
    res.end("Ok.");
  });
}).listen(0, "127.0.0.1");
await sleep(50);
const F = `http://127.0.0.1:${files.address().port}`;

const dir = mkdtempSync(join(tmpdir(), "fp-dlui-"));
const data = join(dir, "root");
mkdirSync(join(data, "inbox/new"), { recursive: true });
writeFileSync(
  join(dir, "t.conf"),
  `[global]\n  hist: ${dir}/hist\n  p: ${PORT}\n  fetch\n  fetch-lan: 127.0.0.0/8\n  fetch-dir: /inbox\n  fetch-qbt: http://127.0.0.1:${qbit.address().port}\n  fetch-qbt-map: /inbox=/data\n[accounts]\n  al: alpassword\n  bo: bopassword\n[/]\n  ${data}\n  accs:\n    rwmda: al\n    r: bo\n`,
);
const srv = spawn(BIN, ["-c", join(dir, "t.conf")], { stdio: ["ignore", "pipe", "pipe"] });
let log = "";
srv.stdout.on("data", (d) => (log += d));
srv.stderr.on("data", (d) => (log += d));
for (let i = 0; i < 100; i++) {
  try { if ((await fetch(`${BASE}/.cpr/health`)).ok) break; } catch {}
  await sleep(100);
}

const b = await chromium.launch({ executablePath: exe, args: ["--no-sandbox"] });
const ctx = await b.newContext({ viewport: { width: 1100, height: 820 }, extraHTTPHeaders: { PW: "alpassword" } });
const pg = await ctx.newPage();
const problems = [];
pg.on("console", (m) => { if (m.type() === "error") problems.push(m.text().slice(0, 200)); });
pg.on("pageerror", (e) => problems.push("pageerror: " + String(e).slice(0, 200)));
const shot = (n, p = pg) => p.screenshot({ path: join(SHOTS, n + ".png") });
const row = (t) => pg.locator(".dl-row", { hasText: t });
const state = (t, s, ms = 20000) => row(t).and(pg.locator(`[data-state="${s}"]`)).first().waitFor({ timeout: ms }).then(() => true, () => false);

try {
  await pg.goto(BASE + "/");
  await pg.getByRole("button", { name: "downloads" }).click();
  await pg.locator(".dl-page textarea").waitFor();
  check("opens with the suggested folder", (await pg.locator(".dl-dir").innerText()).includes("/inbox"));
  check("lists qBittorrent's torrents", await state("Big Buck Bunny", "downloading"));
  const box = pg.locator(".dl-page textarea");

  await box.fill(`${F}/quick.bin\nmagnet:?xt=urn:btih:${"c".repeat(40)}&dn=Sintel\ncurl -T secret ${F}/x`);
  await pg.locator(".dl-found li").nth(2).waitFor();
  const said = await pg.locator(".dl-found").innerText();
  check("explains each line", /quick\.bin/.test(said) && /Sintel/.test(said) && /qBittorrent/.test(said) && /aria2/.test(said), said);
  await shot("dl-explained");
  await pg.locator(".dl-add button.primary").click();
  check("the link arrives", await state("quick.bin", "done"));
  check("in the folder", existsSync(join(data, "inbox/quick.bin")) && statSync(join(data, "inbox/quick.bin")).size === 1 << 20);
  check("the magnet reached qBittorrent", (await state("Sintel", "searching")) && qlog.some((l) => l.startsWith("torrents/add") && l.includes("/data")));

  // another folder, a cookie, and a name from the server
  await pg.locator(".dl-dir").click();
  await pg.locator(".fp-name", { hasText: "new" }).click();
  await pg.getByRole("button", { name: "save here" }).click();
  await box.fill(`curl '${F}/report' \\\n  -H 'Cookie: token=1' --compressed`);
  await pg.locator(".dl-found .dl-via", { hasText: "curl" }).waitFor();
  await pg.locator(".dl-add button.primary").click();
  check("a curl command with a cookie", await state("report 2024.pdf", "done"));
  check("goes to the chosen folder", existsSync(join(data, "inbox/new/report 2024.pdf")) && readFileSync(join(data, "inbox/new/report 2024.pdf"), "utf8") === "pdf");

  await box.fill(`${F}/missing.zip`);
  await pg.locator(".dl-found li").first().waitFor();
  await pg.locator(".dl-add button.primary:enabled").click();
  check("a failure is shown", await state("missing.zip", "failed"));
  const why = await row("missing.zip").locator(".dl-err").innerText();
  check("and says why", /no such file/i.test(why), why);

  await box.fill(`${F}/slow.iso`);
  await pg.locator(".dl-found li").first().waitFor();
  await pg.locator(".dl-add button.primary:enabled").click();
  await state("slow.iso", "downloading");
  await pg.waitForFunction(() => [...document.querySelectorAll(".dl-row")].some((r) => /slow\.iso/.test(r.innerText) && / of /.test(r.innerText) && /\/s/.test(r.innerText)), null, { timeout: 15000 }).then(() => check("progress and speed", true), () => check("progress and speed", false));
  await shot("dl-running");
  await row("slow.iso").getByLabel("pause").click();
  check("pauses", await state("slow.iso", "paused"));
  await row("slow.iso").getByLabel("resume").click();
  check("goes on and finishes", await state("slow.iso", "done", 25000));
  check("whole", statSync(join(data, "inbox/new/slow.iso")).size === 4 << 20);

  await row("Big Buck Bunny").getByLabel("pause").click();
  check("a torrent pauses", await state("Big Buck Bunny", "paused"));
  await row("Big Buck Bunny").getByLabel("remove and delete its files").click();
  await pg.locator(".dlg button", { hasText: /^delete$/ }).click();
  await row("Big Buck Bunny").waitFor({ state: "detached", timeout: 8000 });
  check("a torrent is deleted with its files", qlog.some((l) => /torrents\/delete .*deleteFiles=true/.test(l)));
  await pg.getByRole("button", { name: "clear finished" }).click();
  await row("quick.bin").waitFor({ state: "detached", timeout: 8000 });
  check("clearing keeps the files", existsSync(join(data, "inbox/quick.bin")));

  const leftover = ["inbox", "inbox/new"].flatMap((d) => readdirSync(join(data, d))).filter((f) => f.startsWith(".fileparty"));
  check("no staging folder is left", !leftover.length, leftover.join());
  await pg.keyboard.press("Escape");
  await sleep(300);
  check("Esc leaves no trace in the address", !pg.url().includes("?"));
  check("Esc closes it", (await pg.locator(".dl-page").count()) === 0);

  const phone = await b.newContext({ viewport: { width: 390, height: 800 }, extraHTTPHeaders: { PW: "alpassword" } });
  const pp = await phone.newPage();
  await pp.goto(BASE + "/?downloads");
  await pp.locator(".dl-row").first().waitFor();
  const wide = await pp.evaluate(() => { const e = document.querySelector(".dl-page"); return e.scrollWidth - e.clientWidth; });
  check("fits a phone", wide <= 0, `${wide}px too wide`);
  await shot("dl-phone", pp);

  const other = await b.newContext({ extraHTTPHeaders: { PW: "bopassword" } });
  const op = await other.newPage();
  await op.goto(BASE + "/");
  await op.getByTitle("control panel", { exact: false }).first().waitFor();
  check("hidden from accounts that may not use it", (await op.getByRole("button", { name: "downloads" }).count()) === 0);
  check("no errors in the console", !problems.length, problems.join(" | "));
} catch (e) {
  check("ran to the end", false, String(e).slice(0, 400));
  await shot("dl-crash");
}
await b.close();
srv.kill();
files.close(); files.closeAllConnections();
qbit.close(); qbit.closeAllConnections();
if (fail) console.log(log.slice(-3000));
rmSync(dir, { recursive: true, force: true });
console.log(`${pass} passed, ${fail} failed; screenshots in ${SHOTS}`);
process.exit(fail ? 1 : 0);

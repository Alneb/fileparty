// Browser smoke test for the UI, driven against a REAL copyparty.
//
// The node suites (up2k-test / up2k-stress) exercise the upload protocol with
// api.js in isolation. This one drives the actual Svelte app in Chromium, so it
// covers what those cannot: rendering, navigation, and the upload path as a
// user actually triggers it. Any console error or page exception anywhere in
// the run fails the suite — silent JS errors are exactly what a protocol test
// will never notice.
//
// Run:
//   fileparty -p 3928 --e2ds -v <data>:files:rwmd   (data: README.md starting "# Smoke", a folder sub/;
//   --e2ds: the file index, for the find-copies step; without it that step is skipped)
//   or upstream with the app served beside it: python3 -m copyparty -p 3928 -v <data>:/files:rwmd --wram
//   node test/ui-smoke.mjs <data-dir> [http://127.0.0.1:3928]

import { chromium, devices } from "playwright-core";
import { chromiumPath } from "./chromium.mjs";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { randomBytes } from "node:crypto";
import { join } from "node:path";

const DATA = process.argv[2];
const BASE = process.argv[3] || "http://127.0.0.1:3928";

// the settings dialog (SettingsDialog.svelte, the layout): one area per page, picked in its
// left column; a row is found by its exact label; on/off settings are switches
const stArea = (pg, area) => pg.locator(".settings nav .nav", { hasText: area }).click();
const stRow = (pg, label) => pg.locator(".st-row").filter({ has: pg.locator(".st-name", { hasText: new RegExp(`^${label}$`) }) });
const stClose = (pg) => pg.locator(".settings .close").click();
if (!DATA) { console.error("usage: node test/ui-smoke.mjs <data-dir> [url]"); process.exit(2); }

const exe = chromiumPath();

let pass = 0, fail = 0;
const check = (name, ok, detail = "") => {
  if (ok) { pass++; console.log(`  ok   ${name}`); }
  else { fail++; console.log(`  FAIL ${name}${detail ? " — " + detail : ""}`); }
};

const b = await chromium.launch({ executablePath: exe, args: ["--no-sandbox"] });
const ctx = await b.newContext();
const pg = await ctx.newPage();

// Collect every problem the page reports. Checked at the end AND used to fail
// individual steps, so a stray exception cannot hide behind a passing assertion.
const problems = [];
pg.on("console", (m) => { if (m.type() === "error") problems.push("console: " + m.text().slice(0, 180)); });
pg.on("pageerror", (e) => problems.push("pageerror: " + String(e).slice(0, 180)));
pg.on("requestfailed", (r) => {
  const u = r.url(), err = r.failure()?.errorText || "";
  // ERR_ABORTED is the browser cancelling an in-flight request because the UI
  // navigated away — that is correct behaviour (thumbnails abort on unmount),
  // not a fault. Anything else is a genuine network/loading failure.
  if (u.startsWith("data:") || err.includes("ERR_ABORTED")) return;
  problems.push(`reqfail: ${u.slice(0, 100)} ${err}`);
});
const since = () => problems.length;
const newProblems = (n) => problems.slice(n);

const settle = (ms = 1200) => pg.waitForTimeout(ms);

console.log(`UI smoke against ${BASE}\n  data: ${DATA}\n  chromium: ${exe}\n`);

// ---------------------------------------------------------------- virtual root
// `/` above every volume: the server must hand a browser the app (not the stock page), and the
// app lists the mount points through `?ls`. Regression: it got the stock page.
{
  const p0 = since();
  await pg.goto(`${BASE}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(2000);
  const names = await pg.locator(".card .name").allInnerTexts();
  check("virtual root opens the app and lists the mount points",
        names.some((t) => t.includes("files")), names.join(",") || "(no cards: stock page?)");
  check("virtual root produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- load
await pg.goto(`${BASE}/?root=files`, { waitUntil: "domcontentloaded", timeout: 20000 });
await settle(2500);
{
  const n = await pg.locator(".card").count();
  check("root listing renders cards", n > 0, `cards=${n}`);
  check("README from the data volume renders",
        (await pg.locator("h1").first().innerText().catch(() => "")).includes("Smoke"),
        await pg.locator("h1").first().innerText().catch(() => "(no h1)"));
  const srv = await pg.locator(".tree-foot").first().innerText().catch(() => ""); // Tree.svelte
  check("server info shows the free disk space as text", /\d \w?i?B free of \d/i.test(srv) && !srv.includes("<"), srv || "(no .tree-foot)");
}

// ---------------------------------------------------------------- thumbnails
// Only meaningful when the server has thumbnailing available and an image is
// present; skipped loudly otherwise so a missing fixture cannot read as a pass.
{
  const p0 = since();
  const hasPic = await pg.locator(".card", { hasText: "pic.png" }).count();
  if (!hasPic) {
    console.log("  skip thumbnails — no pic.png in the fixture");
  } else {
    // wait for the <img> to actually decode, not merely exist
    const loaded = await pg.waitForFunction(() => {
      const im = document.querySelector(".thumb img");
      return !!im && im.complete && im.naturalWidth > 0;
    }, null, { timeout: 10000 }).then(() => true).catch(() => false);
    check("image thumbnail loads and decodes", loaded);
    check("thumbnails produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
  }
}

// ---------------------------------------------------------------- navigate
{
  const p0 = since();
  await pg.locator(".card", { hasText: "sub" }).first().dblclick();
  await settle();
  const inSub = (await pg.evaluate(() => location.pathname)).includes("/sub");
  check("double-click navigates into a folder", inSub, await pg.evaluate(() => location.pathname));
  check("navigating into a folder produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));

  // back out via the browser, exercising the history-driven reload path (popstate)
  const p1 = since();
  await pg.goBack();
  await settle();
  const backNames = await pg.locator(".card .name").allInnerTexts();
  check("browser Back returns to the parent listing", backNames.some((t) => t.includes("sub")), backNames.join(","));
  check("Back produced no JS errors", newProblems(p1).length === 0, newProblems(p1).join(" | "));
}

// ------------------------------------------------- rapid navigation (navSeq)
// Click in and out fast. The navSeq guard exists so an out-of-order listing
// reply cannot render under the wrong path; this at least proves the guard
// doesn't strand the UI (stuck spinner / blank listing) under fast input.
{
  const p0 = since();
  for (let i = 0; i < 4; i++) {
    await pg.locator(".card", { hasText: "sub" }).first().dblclick();
    await pg.waitForTimeout(120);
    await pg.goBack();
    await pg.waitForTimeout(120);
  }
  await settle(2000);
  const n = await pg.locator(".card").count();
  const where = await pg.evaluate(() => location.pathname);
  check("rapid in/out navigation settles on a rendered listing", n > 0, `cards=${n} path=${where}`);
  check("rapid navigation produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- audio the browser cannot play
// A WavPack file: Chromium has no decoder, so the player must ask the server for a transcode
// (`?th=opus`, crates/fp-thumb/src/acode.rs) and play that. Audio opens in the
// player bar (lib/PlayerBar.svelte), whose <audio> elements are not in the DOM: the bar's own
// text is what is checked (the length, the clock moving, "converted").
const barState = () => pg.evaluate(() => {
  const b = document.querySelector(".player");
  if (!b) return null;
  const t = [...b.querySelectorAll(".pl-t")].map((x) => x.textContent.trim());
  return { title: b.querySelector(".pl-title")?.textContent.trim(), sub: b.querySelector(".pl-artist")?.textContent.trim(),
           time: t[0], dur: t[1], playing: !!b.querySelector('.pl-play[title^="pause" i]') };
});
{
  let made = false;
  const dir = join(DATA, "audio-" + randomBytes(2).toString("hex"));
  try {
    mkdirSync(dir);
    execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "sine=d=3", "-c:a", "wavpack", "-y", join(dir, "tone.wv")]);
    made = true;
  } catch (e) {
    console.log("  skip audio transcode step (no ffmpeg with wavpack):", String(e).slice(0, 120));
  }
  if (made) {
    const p0 = since();
    await pg.goto(`${BASE}/files/${dir.split("/").pop()}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
    await settle(2000);
    await pg.locator(".card", { hasText: "tone.wv" }).first().click(); // one click opens a file
    let st = {};
    for (let i = 0; i < 40; i++) {
      await settle(250);
      st = (await barState()) || {};
      if (st.time && st.time !== "0:00") break;
    }
    check("unplayable audio is played as the server's transcode",
          st.title === "tone.wv" && /converted/i.test(st.sub || "") && st.dur === "0:03" && st.time !== "0:00",
          JSON.stringify(st));
    check("audio transcode produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
    await pg.locator(".player .pl-btn[title^='stop and close' i]").click();
  }
}

// ---------------------------------------------------------------- odd folder names
// A folder "100% Why?#": the breadcrumbs decoded the (already decoded) path a second time, and
// "100%" threw a URIError that blanked the page.
{
  const odd = "100% Why?#" + randomBytes(1).toString("hex");
  mkdirSync(join(DATA, odd));
  writeFileSync(join(DATA, odd, "in-odd.txt"), "x\n");
  const p0 = since();
  await pg.goto(`${BASE}/files/${encodeURIComponent(odd)}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1500);
  const crumb = await pg.evaluate(() => document.querySelector(".crumb.current")?.textContent.trim());
  const shown = await pg.locator(".card", { hasText: "in-odd.txt" }).count();
  check("a folder named with % ? # opens", crumb === odd && shown === 1, JSON.stringify({ crumb, shown }));
  check("odd names produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- find copies of local files
// The search form's "find copies of files…": local files are hashed in the browser (never
// uploaded) and the server lists every file with the same content, whatever its name; a file
// with no copy is named under the results. Needs the server's file index (--e2ds): skipped
// when the server says it has none.
{
  const name = "copies-" + randomBytes(2).toString("hex");
  const blob = randomBytes(200000);
  // uploaded over HTTP (PUT), as a user would: the index learns of an upload at once, while a
  // file written straight to disk waits for the next rescan
  for (const to of [`${name}/orig.bin`, `${name}/x/other-name.bin`]) {
    const r = await fetch(`${BASE}/files/${to}`, { method: "PUT", body: blob });
    if (!r.ok) console.log("  PUT", to, r.status);
  }
  const local = join(DATA, "..", "local-" + name);
  mkdirSync(local);
  writeFileSync(join(local, "mine.bin"), blob);
  writeFileSync(join(local, "fresh.bin"), randomBytes(999));
  const p0 = since();
  // the index notices new files on a rescan; give it a moment, then look
  await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1500);
  let r = {};
  for (let attempt = 0; attempt < 3; attempt++) {
    await pg.locator('button[title^="search by size" i]').click();
    await settle(300);
    const [chooser] = await Promise.all([pg.waitForEvent("filechooser"), pg.locator(".sf-find .btn").click()]);
    await chooser.setFiles([join(local, "mine.bin"), join(local, "fresh.bin")]);
    for (let i = 0; i < 20; i++) {
      await settle(250);
      r = await pg.evaluate(() => ({ head: document.querySelector(".sr-head")?.innerText || "", rows: [...document.querySelectorAll(".sr-list tr")].map((t) => t.innerText.replace(/\s+/g, " ").trim()), missing: document.querySelector(".sr-missing")?.textContent || "" }));
      if (/result|⚠/i.test(r.head)) break;
    }
    if (r.rows.length >= 2 || /⚠/.test(r.head)) break;
    await pg.locator(".sr-head button", { hasText: "back to folder" }).click();
    await settle(1500); // the index may lag an upload by a moment
  }
  if (/index/i.test(r.head) && /⚠/.test(r.head)) {
    console.log("  skip find-copies step (the server has no file index; run it with --e2ds)");
  } else {
    check("finding copies lists every copy, renamed ones too",
          r.rows.some((x) => x.startsWith("orig.bin")) && r.rows.some((x) => x.startsWith("other-name.bin") && x.includes("= mine.bin")), JSON.stringify(r));
    check("a local file with no copy is named", /fresh\.bin/i.test(r.missing) && !/mine\.bin/.test(r.missing), JSON.stringify(r.missing));
  }
  check("finding copies produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
  await pg.locator(".sr-head button", { hasText: "back to folder" }).click().catch(() => {});
}

// ---------------------------------------------------------------- open containing folder
// A search hit's folder line is a link (and its menu has "open containing folder"): it opens the
// folder the hit lives in, with the hit under the cursor and selected. Needs the index (--e2ds).
{
  const name = "reveal-" + randomBytes(2).toString("hex");
  for (const to of [`${name}/deep/${name}-hit.txt`, `${name}/deep/aaa.txt`, `${name}/zzz.txt`]) {
    const r = await fetch(`${BASE}/files/${to}`, { method: "PUT", body: "x" });
    if (!r.ok) console.log("  PUT", to, r.status);
  }
  const p0 = since();
  await pg.goto(`${BASE}/files/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1500);
  let rows = [];
  for (let attempt = 0; attempt < 3 && !rows.length; attempt++) {
    await pg.locator(".searchbox input").fill(`${name}-hit`);
    await pg.locator(".searchbox input").press("Enter");
    for (let i = 0; i < 20; i++) {
      await settle(250);
      rows = await pg.locator(".sr-list tr").allInnerTexts();
      if (rows.length || /⚠|nothing/i.test(await pg.locator(".search-results").innerText().catch(() => ""))) break;
    }
    if (!rows.length) await settle(1500); // the index may lag an upload by a moment
  }
  if (!rows.length) {
    check("a search finds the uploaded file (for open containing folder)", false, "no hits");
  } else {
    await pg.locator(".sr-list tr .sr-pathbtn").first().click();
    await settle(1500);
    const r = await pg.evaluate(() => ({
      path: decodeURIComponent(location.pathname),
      results: !!document.querySelector(".search-results"),
      sel: [...document.querySelectorAll("tr.selected .name, .selected .name")].map((x) => x.textContent.trim()),
      cur: [...document.querySelectorAll("tr.cursor .name, .cursor .name")].map((x) => x.textContent.trim()),
    }));
    check("the hit's folder link opens the containing folder",
          r.path === `/files/${name}/deep/` && !r.results, JSON.stringify(r));
    check("the hit is selected and under the cursor there",
          r.sel.some((t) => t.includes(`${name}-hit.txt`)) && r.sel.length === 1 && r.cur.some((t) => t.includes(`${name}-hit.txt`)), JSON.stringify(r));
    // the same from the hit's menu
    await pg.goto(`${BASE}/files/`, { waitUntil: "domcontentloaded", timeout: 20000 });
    await settle(1200);
    await pg.locator(".searchbox input").fill(`${name}-hit`);
    await pg.locator(".searchbox input").press("Enter");
    await pg.locator(".sr-list tr").first().waitFor({ timeout: 8000 }).catch(() => {});
    await pg.locator(".sr-list tr .menu-btn").first().click();
    await pg.locator(".ctx-item", { hasText: "open containing folder" }).click();
    await settle(1500);
    const m = await pg.evaluate(() => decodeURIComponent(location.pathname));
    check("the hit's menu has open containing folder", m === `/files/${name}/deep/`, m);
  }
  check("open containing folder produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- open as text
// The context menu's "open as text" shows any file in the reader (upstream's rc_txt).
{
  const name = "astext-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  writeFileSync(join(DATA, name, "settings.dat"), "key = value\nother = 2\n");
  const p0 = since();
  await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1200);
  await pg.locator(".card", { hasText: "settings.dat" }).first().click({ button: "right" });
  await pg.locator(".ctx .ctx-item", { hasText: "open as text" }).click();
  await pg.waitForFunction(() => document.querySelector(".editor-wrap")?.innerText.includes("key = value"), null, { timeout: 15000 }).catch(() => {});
  const shown = await pg.evaluate(() => document.querySelector(".editor-wrap")?.innerText || "");
  check("open as text shows any file in the reader", shown.includes("key = value"), shown.slice(0, 80));
  await pg.keyboard.press("Escape");
  check("open as text produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- an edit made elsewhere
// Saving checks that the file did not change since it was opened: the other version is kept
// ("save mine as a copy"), never overwritten without asking (before, the last save
// silently won).
{
  const name = "conflict-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  const file = join(DATA, name, "note.md");
  writeFileSync(file, "# Note\n\nfirst\n");
  const p0 = since();
  await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1200);
  await pg.locator(".card", { hasText: "note.md" }).first().click({ button: "right" });
  await pg.locator(".ctx .ctx-item", { hasText: /^\s*edit/i }).first().click();
  await settle(1000);
  await pg.locator(".editor-wrap textarea").click();
  await pg.keyboard.press("Control+End");
  await pg.keyboard.type("mine\n");
  writeFileSync(file, "# Note\n\nfirst\ntheirs\n"); // changed elsewhere meanwhile
  await pg.keyboard.press("Control+s");
  await settle(800);
  const asked = await pg.locator('.dlg[aria-label="changed on the server" i]').count();
  await pg.locator(".dlg .btn", { hasText: "save mine as a copy" }).click().catch(() => {});
  let copies = [];
  for (let i = 0; i < 20 && !copies.length; i++) { await settle(250); copies = readdirSync(join(DATA, name)).filter((f) => f.includes("conflict") && !f.endsWith(".PARTIAL")); }
  const theirs = readFileSync(file, "utf8");
  const mine = copies.length ? readFileSync(join(DATA, name, copies[0]), "utf8") : "";
  check("a save over an edit made elsewhere asks first", asked === 1, String(asked));
  check("'save mine as a copy' keeps both versions",
        theirs.includes("theirs") && !theirs.includes("mine") && mine.includes("mine") && !mine.includes("theirs"),
        JSON.stringify({ copies, theirs, mine }));
  check("edit conflict produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- paste to upload
// An image on the clipboard pasted into a folder is uploaded there, under a dated name instead of
// the browser's generic "image.png".
{
  const name = "paste-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  const p0 = since();
  await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1200);
  const bytes = [...randomBytes(4096)];
  await pg.evaluate((b) => {
    const dt = new DataTransfer();
    dt.items.add(new File([new Uint8Array(b)], "image.png", { type: "image/png" }));
    document.body.dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
  }, bytes);
  let got = [];
  for (let i = 0; i < 30 && !got.length; i++) { await settle(250); got = readdirSync(join(DATA, name)).filter((f) => !f.startsWith(".")); }
  const same = got.length === 1 && Buffer.compare(readFileSync(join(DATA, name, got[0])), Buffer.from(bytes)) === 0;
  check("a pasted image is uploaded under a dated name", same && /^pasted \d{4}-\d\d-\d\d \d\d-\d\d-\d\d\.png$/i.test(got[0]), JSON.stringify(got));
  check("paste to upload produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- the selection bar on a phone
// Every button of the selection bar must be inside the screen: it used to run off both edges of
// a phone (centred, one line), leaving "all", "invert", "delete" and × out of reach.
{
  const name = "bb-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  writeFileSync(join(DATA, name, "a.txt"), "a");
  const pctx = await b.newContext(devices["Pixel 7"]);
  const pp = await pctx.newPage();
  await pp.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await pp.waitForTimeout(1200);
  await pp.locator(".card").first().click({ modifiers: ["Control"] });
  await pp.waitForTimeout(400);
  const out = await pp.evaluate(() => [...document.querySelectorAll(".bulkbar button, .bulkbar a")]
    .map((x) => [x.textContent.trim() || x.title || "×", x.getBoundingClientRect()])
    .filter(([, r]) => r.left < 0 || r.right > innerWidth).map(([t]) => t));
  check("every selection-bar button is on a phone's screen", out.length === 0, "off screen: " + out.join(", "));
  // the toolbar's pop-ups close with Esc like every other menu (they stayed open, their backdrop
  // swallowing the next tap)
  await pp.keyboard.press("Escape"); // clear the selection first
  await pp.waitForTimeout(250);
  let left = [];
  for (const sel of [".toolbar button[title='more actions' i]", ".tabs .upsplit button"]) {
    await pp.locator(sel).click();
    await pp.waitForTimeout(250);
    await pp.keyboard.press("Escape");
    await pp.waitForTimeout(250);
    if (await pp.locator(".more-pop").count()) left.push(sel);
  }
  check("Esc closes the toolbar's pop-ups", left.length === 0, "still open: " + left.join(", "));
  await pctx.close();
}

// ---------------------------------------------------------------- menus on a phone in landscape
// 800×360: the file menu was taller than the screen (delete and properties below it) and the
// toolbar's right-aligned pop-ups opened off the left edge (lib/onscreen.js, `.ctx` max-height).
{
  const name = "land-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  writeFileSync(join(DATA, name, "a.txt"), "a");
  const lctx = await b.newContext({ ...devices["Pixel 7"], viewport: { width: 800, height: 360 } });
  const lp = await lctx.newPage();
  await lp.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await lp.waitForTimeout(1200);
  const box = (sel) => lp.locator(sel).first().evaluate((x) => {
    const r = x.getBoundingClientRect();
    return { l: Math.round(r.left), r: Math.round(r.right), t: Math.round(r.top), b: Math.round(r.bottom), scrolls: x.scrollHeight > x.clientHeight };
  });
  await lp.locator(".card .menu-btn").first().click();
  await lp.waitForTimeout(300);
  const menu = await box(".ctx");
  await lp.locator(".ctx .ctx-item", { hasText: "properties" }).scrollIntoViewIfNeeded();
  const last = await box(".ctx .ctx-item >> text=properties");
  check("landscape phone: the file menu fits, its last item reachable",
        menu.t >= 0 && menu.b <= 360 && last.b <= 360, JSON.stringify({ menu, last }));
  await lp.keyboard.press("Escape");
  await lp.waitForTimeout(200);
  const pops = [];
  for (const btn of [".toolbar button[title='more actions' i]", ".toolbar .upsplit .btn"]) {
    await lp.locator(btn).first().click();
    await lp.waitForTimeout(300);
    pops.push(await box(".more-pop"));
    await lp.keyboard.press("Escape");
    await lp.waitForTimeout(200);
  }
  check("landscape phone: the toolbar pop-ups open inside the screen",
        pops.length === 2 && pops.every((p) => p.l >= 0 && p.r <= 800), JSON.stringify(pops));
  await lctx.close();
}

// ---------------------------------------------------------------- the markdown editor on a phone
// At 360 px the text and its preview were two columns of ~170 px: now the editor opens without
// the preview there, and with it switched on the two stack (Editor.svelte, app.css .ed-body.split).
{
  const name = "edph-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  writeFileSync(join(DATA, name, "n.md"), "# T\n\nsome text\n");
  const ectx = await b.newContext({ ...devices["Pixel 7"], viewport: { width: 360, height: 640 } });
  const ep = await ectx.newPage();
  await ep.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await ep.waitForTimeout(1200);
  await ep.locator(".card", { hasText: "n.md" }).first().click();
  await ep.waitForTimeout(1000);
  await ep.locator(".editor-wrap button", { hasText: "edit" }).first().click();
  await ep.waitForTimeout(800);
  const before = await ep.locator(".ed-preview").count();
  await ep.locator(".editor-wrap button", { hasText: "preview" }).first().click();
  await ep.locator(".ed-preview").waitFor({ timeout: 15000 }).catch(() => {});
  await ep.waitForTimeout(400);
  const pos = await ep.evaluate(() => {
    const a = document.querySelector(".ed-area")?.getBoundingClientRect(), p = document.querySelector(".ed-preview")?.getBoundingClientRect();
    return a && p ? { areaW: Math.round(a.width), prevTop: Math.round(p.top), areaBottom: Math.round(a.bottom) } : null;
  });
  check("phone: the markdown editor opens without the side preview; switched on, it goes below",
        before === 0 && pos && pos.areaW > 300 && pos.prevTop >= pos.areaBottom - 1, JSON.stringify({ before, pos }));
  await ectx.close();
}

// ---------------------------------------------------------------- camera names on a phone
// One line showed "IMG_20231105_1…" on every card of a phone's three columns: the names now take
// two lines, broken after "_" first, so a camera name is shown whole.
{
  const name = "camn-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  for (const n of ["IMG_20231105_123451.jpg", "IMG_20231105_123452.jpg"]) writeFileSync(join(DATA, name, n), "x");
  const cctx = await b.newContext(devices["Pixel 7"]);
  const cp = await cctx.newPage();
  await cp.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await cp.waitForTimeout(1200);
  const shown = await cp.evaluate(() => [...document.querySelectorAll(".card .name")].map((x) => [x.textContent, x.scrollHeight <= x.clientHeight + 1 && x.scrollWidth <= x.clientWidth + 1, Math.round(x.getBoundingClientRect().width)]));
  check("phone: a camera file name is shown whole on its card", shown.length === 2 && shown.every(([, whole]) => whole), JSON.stringify(shown));
  await cctx.close();
}

// ---------------------------------------------------------------- list view: the thumbnail opens
// A tap on a photo's thumbnail in the list selected the row (only the name opened it).
{
  const name = "lthumb-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  // portrait: it fills the stage's height, where the "1 / 2" counter sat over its bottom edge
  execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=480x900", "-frames:v", "1", "-y", join(DATA, name, "p.jpg")]);
  execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=320x240", "-frames:v", "1", "-y", join(DATA, name, "q.jpg")]);
  await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1200);
  await pg.locator("button[title*='list' i]").first().click();
  await settle(400);
  await pg.locator("tr", { hasText: "p.jpg" }).locator("td.c-icon").click();
  await settle(800);
  check("list view: a click on the thumbnail opens the photo", (await pg.locator(".lightbox").count()) === 1 && (await pg.locator(".bulkbar").count()) === 0);
  const over = await pg.evaluate(() => {
    const c = document.querySelector(".lb-count")?.getBoundingClientRect(), r = document.querySelector(".lightbox img")?.getBoundingClientRect();
    return c && r ? !(r.bottom <= c.top || r.top >= c.bottom || r.right <= c.left || r.left >= c.right) : "missing";
  });
  check("the viewer's counter does not cover the photo", over === false, String(over));
  await pg.keyboard.press("Escape");
  await settle(300);
  await pg.locator("button[title*='grid' i]").first().click();
}

// The viewer held the file by its position in the listing: a file arriving above the open one
// (an upload, the 15 s poll, a focus refetch) switched the viewer to another file.
{
  const name = "lbkeep-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=320x240", "-frames:v", "1", "-y", join(DATA, name, "m.jpg")]);
  execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=320x240", "-frames:v", "1", "-y", join(DATA, name, "z.jpg")]);
  await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1200);
  await pg.locator(".card", { hasText: "m.jpg" }).first().click();
  await settle(800);
  const title = () => pg.evaluate(() => document.querySelector(".lightbox .lb-title")?.textContent || "");
  const before = await title();
  // a file that sorts first appears, and the listing reloads (the focus refetch; its 5 s gap)
  execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=320x240", "-frames:v", "1", "-y", join(DATA, name, "a.jpg")]);
  await settle(5500);
  await pg.evaluate(() => window.dispatchEvent(new Event("focus")));
  await pg.waitForFunction(() => /\/ 3/.test(document.querySelector(".lb-count")?.textContent || ""), null, { timeout: 15000 }).catch(() => {});
  const after = await title();
  const count = await pg.evaluate(() => document.querySelector(".lb-count")?.textContent || "");
  check("the open file stays open when the listing changes under it",
        before === "m.jpg" && after === "m.jpg" && count.trim() === "2 / 3", JSON.stringify({ before, after, count }));
  await pg.keyboard.press("Escape");
  await settle(300);
}

// ---------------------------------------------------------------- moving files
// Cut and paste (keys), undo, a batch whose first item's name is already taken (the rest still
// moves, the
// refusal is said in plain words; it used to stop at the first failure, silently leaving the
// rest behind, with "moved failed after 0: HTTP 400: mv2: target file exists"), a folder into
// its own subfolder (refused), and dragging a card onto a folder.
{
  const p0 = since();
  const name = "mv-" + randomBytes(2).toString("hex");
  const dir = join(DATA, name);
  mkdirSync(join(dir, "sub"), { recursive: true });
  mkdirSync(join(dir, "d", "inner"), { recursive: true });
  for (const [f, t] of [["z.txt", "Z"], ["b.txt", "B"], ["x.txt", "mine"], ["sub/x.txt", "theirs"], ["g.txt", "G"]]) writeFileSync(join(dir, f), t);
  const ls = (d = "") => readdirSync(join(dir, d)).sort().join(",");
  const toast = async () => (await pg.locator(".toast").allTextContents()).join(" | ");
  const inApp = async (re) => { await pg.locator(".card .name", { hasText: re }).first().dblclick(); await settle(900); };
  const up = async () => { await pg.locator(".crumbs a", { hasText: name }).first().click(); await settle(900); };
  await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1200);
  for (const f of ["x.txt", "z.txt"]) await pg.locator(".card", { hasText: f }).first().click({ modifiers: ["Control"] });
  await pg.keyboard.press("Control+x");
  await settle(200);
  await inApp(/^sub$/);
  await pg.keyboard.press("Control+v");
  await settle(1500);
  const t1 = await toast();
  check("a batch move with one name taken moves the rest and says why the other stayed",
        ls("sub") === "x.txt,z.txt" && existsSync(join(dir, "x.txt")) && readFileSync(join(dir, "sub", "x.txt"), "utf8") === "theirs" &&
        /moved 1 of 2/i.test(t1) && /x\.txt \(a file or folder with that name is already there\)/i.test(t1), `${ls("sub")} | ${t1}`);
  await pg.keyboard.press("Control+z");
  await settle(1500);
  check("undo puts the moved file back", existsSync(join(dir, "z.txt")) && ls("sub") === "x.txt", ls() + " | " + ls("sub"));
  await up();
  await pg.locator(".card .name", { hasText: /^d$/ }).first().click({ modifiers: ["Control"] });
  await pg.keyboard.press("Control+x");
  await settle(200);
  await inApp(/^d$/);
  await inApp(/^inner$/);
  await pg.keyboard.press("Control+v");
  await settle(1500);
  const t2 = await toast();
  check("a folder into its own subfolder is refused, in plain words", ls("d") === "inner" && /cannot go inside itself/i.test(t2), t2);
  await up();
  await pg.locator(".card", { hasText: "g.txt" }).first().dragTo(pg.locator(".card", { hasText: "sub" }).first());
  await settle(1500);
  check("dragging a file onto a folder moves it", ls("sub") === "g.txt,x.txt" && !existsSync(join(dir, "g.txt")), ls("sub"));
  // the two refusals are the server's 400s, which the browser logs: expected here, so they are
  // taken out of the run's problems (only JS errors count)
  problems.splice(p0, Infinity, ...newProblems(p0).filter((x) => !/status of 400/i.test(x)));
  check("moving produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- leaving with unsaved work
// Reloading or closing the tab with an unsaved edit dropped it without a word: the editor now
// asks (beforeunload) while it has changes; so does the app while uploads run.
{
  const name = "leave-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  writeFileSync(join(DATA, name, "n.txt"), "original\n");
  const lp = await ctx.newPage();
  const seen = [];
  lp.on("dialog", async (d) => { seen.push(d.type()); await d.accept(); });
  await lp.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await lp.waitForTimeout(1200);
  await lp.locator(".card", { hasText: "n.txt" }).first().click();
  await lp.waitForTimeout(900);
  await lp.locator(".editor-wrap button", { hasText: /^\s*edit\s*$/i }).first().click();
  await lp.waitForTimeout(400);
  await lp.locator(".ed-area").fill("changed, not saved");
  await lp.waitForTimeout(200);
  await lp.close({ runBeforeUnload: true });
  for (let i = 0; i < 20 && !seen.length; i++) await pg.waitForTimeout(100);
  check("closing the tab with an unsaved edit asks first", seen.includes("beforeunload"), JSON.stringify(seen));
}

// ---------------------------------------------------------------- Back closes the viewer
// On a phone Back is how a photo is closed. It went up a folder instead (the viewer closing as
// a side effect), and with a document open it changed the folder under the still-open document.
// Now a viewer owns a history entry (lib/layers.js): Back closes it and stays; after Esc, Back
// leaves the folder in one press; an unsaved edit asks before closing.
{
  const name = "back-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name, "inner"), { recursive: true });
  execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=320x240", "-frames:v", "1", "-y", join(DATA, name, "inner", "p.jpg")]);
  writeFileSync(join(DATA, name, "inner", "n.txt"), "x\n");
  const inner = `/files/${name}/inner/`;
  const where = () => decodeURIComponent(new URL(pg.url()).pathname);
  await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1200);
  await pg.locator(".card", { hasText: "inner" }).first().dblclick();
  await settle(1000);
  await pg.locator(".card", { hasText: "p.jpg" }).first().click();
  await settle(700);
  await pg.goBack();
  await settle(700);
  check("Back closes the photo and stays in the folder", where() === inner && (await pg.locator(".lightbox").count()) === 0, where());
  await pg.locator(".card", { hasText: "n.txt" }).first().click();
  await settle(900);
  await pg.goBack();
  await settle(700);
  check("Back closes a document and stays in the folder", where() === inner && (await pg.locator(".editor-wrap").count()) === 0, where());
  await pg.locator(".card", { hasText: "p.jpg" }).first().click();
  await settle(600);
  await pg.keyboard.press("Escape");
  await settle(500);
  await pg.goBack();
  await settle(900);
  check("after closing the photo with Esc, one Back leaves the folder", where() === `/files/${name}/`, where());
  await pg.goForward();
  await settle(900);
  await pg.locator(".card", { hasText: "n.txt" }).first().click();
  await settle(900);
  await pg.locator(".editor-wrap button", { hasText: /^\s*edit\s*$/i }).first().click();
  await settle(300);
  await pg.locator(".ed-area").fill("unsaved");
  await pg.goBack();
  await settle(700);
  check("Back with an unsaved edit asks first", (await pg.locator(".editor-wrap").count()) === 1 && /discard/i.test(await pg.locator(".editor-wrap").innerText()), where());
  await pg.locator(".editor-wrap button", { hasText: "discard" }).first().click();
  await settle(500);
  // menus and dialogs too, innermost first: a rename dialog over the photo, then the photo
  await pg.locator(".card", { hasText: "p.jpg" }).first().click();
  await settle(600);
  await pg.locator(".lightbox button[title*='rename' i]").first().click();
  await settle(400);
  await pg.goBack();
  await settle(500);
  const mid = [await pg.locator(".dlg").count(), await pg.locator(".lightbox").count()];
  await pg.goBack();
  await settle(500);
  check("Back closes a dialog over the photo first, then the photo",
        mid[0] === 0 && mid[1] === 1 && (await pg.locator(".lightbox").count()) === 0 && where() === inner, JSON.stringify(mid) + " " + where());
}

// ---------------------------------------------------------------- keys: going up keeps your place
// Backspace to the parent left no cursor; it now sits on the folder you came out of.
{
  const name = "kb-" + randomBytes(2).toString("hex");
  for (const d of ["a", "b", "c"]) mkdirSync(join(DATA, name, d), { recursive: true });
  // through the server, so the index counts it (the card's count comes from the index)
  await fetch(`${BASE}/files/${name}/a/only.txt`, { method: "PUT", body: "1" });
  await pg.goto(`${BASE}/files/${name}/b/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1000);
  await pg.keyboard.press("Backspace");
  await settle(1000);
  const cur = await pg.evaluate(() => document.querySelector(".cursor .name")?.textContent || null);
  await pg.keyboard.press("ArrowRight");
  await settle(150);
  const next = await pg.evaluate(() => document.querySelector(".cursor .name")?.textContent || null);
  check("Backspace to the parent puts the cursor on the folder left, and the arrows go on from it", cur === "b" && next === "c", JSON.stringify([cur, next]));
  const sub = (await pg.locator(".card").filter({ has: pg.locator(".name", { hasText: /^a$/ }) }).first().locator(".sub").textContent()).trim();
  check("a folder card with one file says \"… · 1 file\" (size · recursive file count; it once said \"1 items\")", / · 1 file$/.test(sub), sub);
}

// ---------------------------------------------------------------- closing the viewer keeps your place
// After stepping through photos, closing the viewer left the grid where you started (and past
// the first 300 cards the photo you were on was not even drawn): the cursor now goes to the
// last photo shown, and the grid scrolls to it.
{
  const name = "place-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=160x120", "-frames:v", "1", "-y", join(DATA, name, "IMG_0000.jpg")]);
  const one = readFileSync(join(DATA, name, "IMG_0000.jpg"));
  for (let i = 1; i < 320; i++) writeFileSync(join(DATA, name, `IMG_${String(i).padStart(4, "0")}.jpg`), one);
  await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1500);
  // a big folder is drawn in steps as you scroll
  const far = pg.locator(".card", { hasText: "IMG_0290.jpg" }).first();
  for (let i = 0; i < 40 && !(await far.count()); i++) {
    await pg.locator(".card").last().scrollIntoViewIfNeeded();
    await pg.waitForTimeout(100);
  }
  await far.click();
  await settle(600);
  for (let i = 0; i < 20; i++) { await pg.keyboard.press("ArrowRight"); await pg.waitForTimeout(50); }
  await settle(500);
  await pg.keyboard.press("Escape");
  await settle(800);
  const st = await pg.evaluate(() => {
    const c = document.querySelector(".cursor"), r = c?.getBoundingClientRect();
    return { cursor: c?.querySelector(".name")?.textContent || null, visible: !!r && r.top >= 0 && r.bottom <= innerHeight };
  });
  check("closing the viewer puts the cursor on the last photo shown, in view", st.cursor === "IMG_0310.jpg" && st.visible, JSON.stringify(st));
}

// ---------------------------------------------------------------- pinch and pan a photo (phone)
// Two fingers zoomed the whole page (the photo viewer ignored them), and a zoomed photo could not
// be moved with a finger (panning listened to the mouse only). Multi-touch through the devtools
// protocol: pinch out → the photo zooms, the page does not; one finger → it pans; pinch back in
// → it fits again; a swipe at the fit still changes photo.
{
  const name = "pinch-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=1200x900", "-frames:v", "1", "-y", join(DATA, name, "a.jpg")]);
  writeFileSync(join(DATA, name, "b.jpg"), readFileSync(join(DATA, name, "a.jpg")));
  const tctx = await b.newContext(devices["Pixel 7"]);
  const tp = await tctx.newPage();
  const cdp = await tctx.newCDPSession(tp);
  const touch = (type, pts) => cdp.send("Input.dispatchTouchEvent", { type, touchPoints: pts.map(([x, y], id) => ({ x, y, id })) });
  const tf = () => tp.evaluate(() => document.querySelector(".lightbox img.lb-media")?.style.transform || "");
  const scaleOf = (t) => +(/scale\(([\d.]+)\)/.exec(t)?.[1] || 0);
  await tp.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await tp.waitForTimeout(1200);
  await tp.locator(".card", { hasText: "a.jpg" }).first().click();
  await tp.waitForTimeout(1000);
  const [cx, cy] = [206, 450];
  await touch("touchStart", [[cx - 50, cy], [cx + 50, cy]]);
  for (let i = 1; i <= 10; i++) { await touch("touchMove", [[cx - 50 - i * 10, cy], [cx + 50 + i * 10, cy]]); await tp.waitForTimeout(16); }
  await touch("touchEnd", []);
  await tp.waitForTimeout(200);
  const zoomed = await tf(), page = await tp.evaluate(() => visualViewport.scale);
  await touch("touchStart", [[cx, cy]]);
  for (let i = 1; i <= 10; i++) { await touch("touchMove", [[cx + i * 8, cy + i * 5]]); await tp.waitForTimeout(16); }
  await touch("touchEnd", []);
  await tp.waitForTimeout(200);
  const panned = await tf();
  check("phone: two fingers zoom the photo, not the page; one finger then pans it",
        scaleOf(zoomed) > 2 && page === 1 && panned !== zoomed && scaleOf(panned) === scaleOf(zoomed), JSON.stringify({ zoomed, page, panned }));
  await touch("touchStart", [[cx - 150, cy], [cx + 150, cy]]);
  for (let i = 1; i <= 10; i++) { await touch("touchMove", [[cx - 150 + i * 14, cy], [cx + 150 - i * 14, cy]]); await tp.waitForTimeout(16); }
  await touch("touchEnd", []);
  await tp.waitForTimeout(200);
  const fit = scaleOf(await tf());
  await touch("touchStart", [[350, cy]]);
  for (let i = 1; i <= 10; i++) { await touch("touchMove", [[350 - i * 25, cy]]); await tp.waitForTimeout(16); }
  await touch("touchEnd", []);
  await tp.waitForTimeout(700);
  const title = (await tp.locator(".lb-title").textContent()).trim();
  check("phone: pinching back in fits the photo again, and a swipe still changes photo", fit === 1 && title === "b.jpg", JSON.stringify({ fit, title }));
  await tctx.close();
}

// ---------------------------------------------------------------- a comic on a phone
// The header wrapped onto two rows (no ⋮ as in the photo viewer) and a swipe did not turn the
// page: one row now, and a sideways swipe goes to the next page.
{
  const name = "cbz-" + randomBytes(2).toString("hex");
  const dir = join(DATA, name);
  mkdirSync(join(dir, ".pages"), { recursive: true });
  for (const n of [1, 2]) execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=400x600", "-frames:v", "1", "-y", join(dir, ".pages", `p${n}.jpg`)]);
  execFileSync("zip", ["-q", "-j", join(dir, "book.cbz"), join(dir, ".pages", "p1.jpg"), join(dir, ".pages", "p2.jpg")]);
  const cctx = await b.newContext(devices["Pixel 7"]);
  const cp = await cctx.newPage();
  const cdp = await cctx.newCDPSession(cp);
  const tp = (type, x, y) => cdp.send("Input.dispatchTouchEvent", { type, touchPoints: type === "touchEnd" ? [] : [{ x, y }] });
  await cp.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await cp.waitForTimeout(1200);
  await cp.locator(".card", { hasText: "book.cbz" }).first().click();
  await cp.waitForTimeout(1800);
  // one row: every visible header item's middle within 20 px of the others'
  const rows = await cp.evaluate(() => {
    const mids = [...document.querySelectorAll(".comic .lb-top > *")].map((x) => x.getBoundingClientRect()).filter((r) => r.width).map((r) => (r.top + r.bottom) / 2);
    return Math.max(...mids) - Math.min(...mids) < 20 ? 1 : 2;
  });
  await tp("touchStart", 350, 500);
  for (let i = 1; i <= 8; i++) { await tp("touchMove", 350 - i * 30, 500); await cp.waitForTimeout(16); }
  await tp("touchEnd");
  await cp.waitForTimeout(700);
  const pg2 = await cp.locator(".comic-pagein").inputValue();
  check("comic on a phone: the header is one row, and a swipe turns the page", rows === 1 && pg2 === "2", JSON.stringify({ rows, pg2 }));
  await cctx.close();
}

// ---------------------------------------------------------------- saving keeps a file's bytes
// The browser sends a text field's line breaks as CRLF, so every save turned "\n" into "\r\n";
// a CRLF file must stay CRLF too. And "new file" with a name already taken wiped that file.
{
  const name = "eol-" + randomBytes(2).toString("hex");
  const dir = join(DATA, name);
  mkdirSync(dir);
  writeFileSync(join(dir, "unix.md"), "one\ntwo\n");
  writeFileSync(join(dir, "dos.txt"), "one\r\ntwo\r\n");
  const edit = async (file, add) => {
    await pg.locator(".card", { hasText: file }).first().click();
    await settle(900);
    await pg.locator(".editor-wrap button", { hasText: /^\s*edit\s*$/i }).first().click();
    await settle(400);
    await pg.locator(".ed-area").press("Control+End");
    await pg.locator(".ed-area").type(add);
    await pg.keyboard.press("Control+s");
    // on a busy computer a save takes a while
    for (let i = 0; i < 40 && !readFileSync(join(dir, file), "utf8").includes("three"); i++) await settle(250);
    await settle(300);
  };
  await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1200);
  await edit("unix.md", "three\n");
  await edit("dos.txt", "three\n");
  const unix = readFileSync(join(dir, "unix.md"), "utf8"), dos = readFileSync(join(dir, "dos.txt"), "utf8");
  check("saving keeps line endings: LF stays LF, CRLF stays CRLF",
        unix === "one\ntwo\nthree\n" && dos === "one\r\ntwo\r\nthree\r\n", JSON.stringify({ unix, dos }));
  await pg.locator(".newsplit > .btn").click();
  await pg.locator("button", { hasText: "new file" }).click();
  await settle(300);
  await pg.locator(".dlg input.dlg-input").fill("unix.md");
  await pg.keyboard.press("Enter");
  await settle(1000);
  const t = (await pg.locator(".toast").allTextContents()).join(" | ");
  check("\"new file\" with a name already taken is refused and leaves the file alone",
        readFileSync(join(dir, "unix.md"), "utf8") === unix && /already exists/i.test(t) && (await pg.locator(".editor-wrap").count()) === 0, t);
}

// ---------------------------------------------------------------- download a selection
// Selected files and folders as one zip: exactly those, with the folder's contents.
{
  const name = "zsel-" + randomBytes(2).toString("hex");
  const dir = join(DATA, name);
  mkdirSync(join(dir, "pick", "deep"), { recursive: true });
  mkdirSync(join(dir, "skip"));
  writeFileSync(join(dir, "x.txt"), "x");
  writeFileSync(join(dir, "y.txt"), "y");
  writeFileSync(join(dir, "pick", "deep", "z.txt"), "z");
  writeFileSync(join(dir, "skip", "no.txt"), "n");
  const zctx = await b.newContext({ acceptDownloads: true });
  const zp = await zctx.newPage();
  await zp.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await zp.waitForTimeout(1200);
  for (const n of [/^x\.txt$/, /^pick$/]) await zp.locator(".card").filter({ has: zp.locator(".name", { hasText: n }) }).first().click({ modifiers: ["Control"] });
  const [dl] = await Promise.all([zp.waitForEvent("download", { timeout: 20000 }), zp.locator(".bulkbar .bb-btn", { hasText: "zip" }).click()]);
  const zf = join(DATA, "..", `${name}.zip`);
  await dl.saveAs(zf);
  const listed = execFileSync("unzip", ["-Z1", zf]).toString().split("\n").filter((l) => l && !l.endsWith("/")).sort();
  check("a selection downloads as one zip with exactly the chosen files and folders", JSON.stringify(listed) === JSON.stringify(["pick/deep/z.txt", "x.txt"]), JSON.stringify(listed));
  await zctx.close();
}

// ---------------------------------------------------------------- one × in the search box
// The browser's own clear button (clears the text, keeps the results) sat beside ours (closes
// the results): two look-alike × doing different things. Only ours is left.
{
  // (getComputedStyle cannot read this vendor pseudo-element: it says "block" either way, so
  // the rule itself is looked for; a screenshot confirmed it hides the button)
  const d = await pg.evaluate(() => [...document.styleSheets].some((sh) => {
    try { return [...sh.cssRules].some((r) => /\.searchbox input::-webkit-search-cancel-button/i.test(r.cssText) && /display: none/i.test(r.cssText)); } catch { return false; }
  }));
  check("the search box has no second, browser-made ×", d, String(d));
}

// ---------------------------------------------------------------- dates follow the UTC setting
// Properties showed the browser's locale ("11/22/2026, 12:20:56 AM") and the viewer the server's
// text, whatever the "times" setting said; now both use the listing's format (settings fmtTs).
{
  const name = "utc-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  writeFileSync(join(DATA, name, "a.txt"), "a");
  await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await pg.evaluate(() => localStorage.setItem("cpp-settings", JSON.stringify({ utc: true })));
  await pg.reload({ waitUntil: "domcontentloaded" });
  await settle(1200);
  await pg.locator(".card", { hasText: "a.txt" }).first().click({ button: "right" });
  await settle(250);
  await pg.locator(".ctx .ctx-item", { hasText: "properties" }).click();
  await settle(400);
  const mod = (await pg.locator(".dlg tr", { hasText: "modified" }).locator("td").textContent().catch(() => "")).trim();
  check("properties: the modified time in the app's format, in UTC when set", /^\d{4}-\d\d-\d\d \d\d:\d\d:\d\dZ$/.test(mod), mod);
  await pg.keyboard.press("Escape");
  await pg.evaluate(() => localStorage.removeItem("cpp-settings"));
}

// ---------------------------------------------------------------- a big folder
// Drawn progressively (lib/progressive.js): the first 300 entries at once, more as the end
// nears; select-all still takes every entry, and End (the keyboard cursor) draws up to the last.
{
  const name = "big-" + randomBytes(2).toString("hex");
  mkdirSync(join(DATA, name));
  for (let i = 1; i <= 1200; i++) writeFileSync(join(DATA, name, `f${String(i).padStart(4, "0")}.txt`), "");
  const p0 = since();
  await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1500);
  const first = await pg.locator(".card, .list tbody tr").count();
  check("a big folder draws its first entries only", first > 0 && first <= 600, String(first));
  await pg.locator(".content").click({ position: { x: 5, y: 5 } }).catch(() => {});
  await pg.keyboard.press("Control+a");
  await settle(300);
  const sel = await pg.locator(".bb-count").textContent().catch(() => "");
  check("select all takes every entry of a big folder", /1200/.test(sel || ""), sel);
  await pg.keyboard.press("Escape");
  await pg.keyboard.press("End");
  await settle(600);
  const last = await pg.evaluate(() => { const el = [...document.querySelectorAll(".card, .list tbody tr")].find((x) => x.textContent.includes("f1200.txt")); if (!el) return "not drawn"; const r = el.getBoundingClientRect(); return r.bottom > 0 && r.top < innerHeight ? "visible" : "off screen"; });
  check("End goes to the last entry of a big folder", last === "visible", last);
  check("big folder produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- the music player
// Three short tracks: a click starts the bar; it goes on to the next track by itself; L and J
// step; the music keeps playing in another folder; × closes the bar.
{
  let made = false;
  const name = "music-" + randomBytes(2).toString("hex");
  const dir = join(DATA, name);
  try {
    mkdirSync(dir);
    for (const [n, f] of [["1 one", 440], ["2 two", 550], ["3 three", 660]])
      execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", `sine=f=${f}:d=1.5`, "-y", join(dir, n + ".wav")]);
    // and one with cover art, after them (z), for the cover check at the end
    execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=300x300", "-frames:v", "1", "-y", join(dir, ".cover.jpg")]);
    execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "sine=d=3", "-i", join(dir, ".cover.jpg"), "-map", "0", "-map", "1",
      "-c:a", "libmp3lame", "-c:v", "copy", "-id3v2_version", "3", "-disposition:v", "attached_pic", "-y", join(dir, "z cover.mp3")]);
    made = true;
  } catch (e) {
    console.log("  skip player step (no ffmpeg):", String(e).slice(0, 120));
  }
  if (made) {
    const p0 = since();
    await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
    await settle(2000);
    // the clicked track plays first, not the folder's first (a bug caught by a screenshot)
    await pg.locator(".card", { hasText: "2 two.wav" }).first().click();
    await settle(600);
    const z = await barState();
    check("the clicked track is the one that plays", z?.title === "2 two.wav", JSON.stringify(z));
    // a WAV has no cover: the server draws a spectrogram (upstream th-spec-p 1), a real picture
    let sp = 0;
    for (let i = 0; i < 20 && !sp; i++) { await settle(200); sp = await pg.locator(".player img.pl-cover").count(); }
    check("a track without cover art shows its spectrogram (the server's, upstream's default)", sp === 1);
    // the seek bar's waveform (?th=p on a song)
    let wv = 0;
    for (let i = 0; i < 20 && !wv; i++) { await settle(200); wv = await pg.locator(".player .pl-wave").count(); }
    check("the seek bar shows the track's waveform", wv === 1);
    await pg.keyboard.press("j"); // back to the first: played < 3 s, so the previous track
    await settle(600);
    const a = await barState();
    check("an audio file opens the player bar, not the lightbox; J goes to the previous track",
          a?.title === "1 one.wav" && !(await pg.locator(".lightbox").count()), JSON.stringify(a));
    check("the playing track is marked in the listing",
          (await pg.locator(".card.now-playing", { hasText: "1 one.wav" }).count()) === 1);
    let b = a;
    for (let i = 0; i < 20 && b?.title === "1 one.wav"; i++) { await settle(250); b = await barState(); }
    // the title changes the moment the track is chosen; playing follows once it has loaded
    for (let i = 0; i < 12 && b && !b.playing; i++) { await settle(250); b = await barState(); }
    check("the next track starts by itself", b?.title === "2 two.wav" && b.playing, JSON.stringify(b));
    await pg.locator("body").click({ position: { x: 5, y: 300 } }).catch(() => {});
    await pg.keyboard.press("l");
    await settle(400);
    const c = await barState();
    await pg.keyboard.press("j");
    await settle(400);
    const d = await barState();
    check("L and J step through the tracks", c?.title === "3 three.wav" && d?.title === "2 two.wav", JSON.stringify([c, d]));
    // "stop after this track": the 1.5 s track ends and the player stays on it, paused
    await pg.locator(".player .pl-stop-after").click();
    let s = await barState();
    for (let i = 0; i < 16 && s?.playing; i++) { await settle(250); s = await barState(); }
    await settle(800); // long enough that a next track would have started
    s = await barState();
    check("stop after this track stops at its end",
          s?.title === "2 two.wav" && !s.playing && !(await pg.locator(".player .pl-stop-after.on").count()), JSON.stringify(s));
    await pg.goto(`${BASE}/files/`, { waitUntil: "domcontentloaded" }).catch(() => {});
    // a full page load ends the music; in-app navigation must not
    await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded" });
    await settle(1500);
    await pg.locator(".card", { hasText: "1 one.wav" }).first().click();
    await settle(400);
    await pg.locator(".crumbs a").last().click(); // the parent folder, in the app
    await settle(800);
    const e = await barState();
    check("the music goes on in another folder",
          !pg.url().includes(name) && /^[12] /.test(e?.title || "") && e.playing, pg.url() + " " + JSON.stringify(e));
    await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded" });
    await settle(1200);
    await pg.locator(".card", { hasText: "z cover.mp3" }).first().click();
    let cov = 0;
    for (let i = 0; i < 20 && !cov; i++) { await settle(200); cov = await pg.locator(".player img.pl-cover").count(); }
    check("a track with cover art shows it in the bar", cov === 1);
    // and in the grid: the cover as the card's picture; a WAV (no cover) has its spectrogram
    let gc = 0;
    for (let i = 0; i < 20 && !gc; i++) { await settle(200); gc = await pg.locator(".card", { hasText: "z cover.mp3" }).locator(".thumb img").count(); }
    let gs = 0;
    for (let i = 0; i < 20 && !gs; i++) { await settle(200); gs = await pg.locator(".card", { hasText: "1 one.wav" }).locator(".thumb img").count(); }
    check("grid: a song's cover art is its card picture; a song without has its spectrogram", gc === 1 && gs === 1);
    await pg.locator(".card", { hasText: "1 one.wav" }).first().click();
    await settle(400);
    await pg.locator(".crumbs a").last().click();
    await settle(800);
    // a right-click on the bar is not one on the folder's empty space: no folder menu (the bar
    // was missing from the window-wide fallback's "not the folder" list at first)
    const box = await pg.locator(".player").boundingBox();
    await pg.mouse.click(box.x + box.width * 0.62, box.y + box.height - 6, { button: "right" });
    await settle(300);
    check("a right-click on the player bar opens no folder menu", (await pg.locator(".ctx").count()) === 0);
    await pg.locator(".player .pl-btn[title^='stop and close' i]").click();
    await settle(200);
    check("× closes the player", !(await barState()));
    check("the player produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
  }
}

// "At the end, the next folder": album "1 a" (one short track) ends and "2 b"'s track starts.
// A folder's own subfolders come first, so "1 a/x" (no music) is looked into and passed over
// on the way (lib/nextfolder.js, unit-tested in test/nextfolder-test.mjs; this checks the
// wiring in the real player).
{
  let made = false;
  const name = "albums-" + randomBytes(2).toString("hex");
  try {
    for (const [d, n, f] of [["1 a", "a1", 440], ["2 b", "b1", 660]]) {
      mkdirSync(join(DATA, name, d), { recursive: true });
      execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", `sine=f=${f}:d=1.2`, "-y", join(DATA, name, d, n + ".wav")]);
    }
    mkdirSync(join(DATA, name, "1 a", "x"));
    writeFileSync(join(DATA, name, "1 a", "x", "note.txt"), "no music here");
    made = true;
  } catch (e) {
    console.log("  skip next-folder step (no ffmpeg):", String(e).slice(0, 120));
  }
  if (made) {
    const p0 = since();
    await pg.goto(`${BASE}/files/${name}/1%20a/`, { waitUntil: "domcontentloaded", timeout: 20000 });
    await settle(1500);
    await pg.locator(".card", { hasText: "a1.wav" }).first().click();
    await settle(300);
    const rep = pg.locator(".player .pl-btn[title*='repeat' i], .player .pl-btn[title^='at the end' i]").first();
    for (let i = 0; i < 4 && !((await rep.getAttribute("title")) || "").startsWith("at the end"); i++) await rep.click();
    const mode = await rep.getAttribute("title");
    let s = await barState();
    for (let i = 0; i < 24 && s?.title !== "b1.wav"; i++) { await settle(250); s = await barState(); }
    for (let i = 0; i < 12 && s && !s.playing; i++) { await settle(250); s = await barState(); } // then it loads
    check("repeat 'next folder': the next album starts when this one ends",
          mode?.startsWith("at the end") && s?.title === "b1.wav" && s.playing, JSON.stringify([mode, s]));
    // (after b1 the walk climbs out of the albums folder and goes on with the volume's next
    // folder that has music: the end of the tree is covered by the unit test)
    // back to "repeat all" for whatever runs later in this browser
    for (let i = 0; i < 4 && !((await rep.getAttribute("title")) || "").startsWith("repeat: the whole"); i++) await rep.click();
    await pg.locator(".player .pl-btn[title^='stop and close' i]").click();
    check("the next-folder walk produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
  }
}

// ---------------------------------------------------------------- what the stock pages used to answer
// The stock copyparty UI is gone: a browser opening `file?edit` (the home
// dashboard's Notes widget frames README.md?edit) gets this app with that file in its editor,
// and `?h` gets its control panel.
{
  const p0 = since();
  writeFileSync(join(DATA, "notes-edit.md"), "# notes\n");
  await pg.goto(`${BASE}/files/notes-edit.md?edit`, { waitUntil: "domcontentloaded", timeout: 20000 });
  let ed = 0;
  for (let i = 0; i < 30 && !ed; i++) { await settle(200); ed = await pg.locator(".editor-wrap").count(); }
  const txt = ed ? await pg.locator(".editor-wrap textarea").first().inputValue().catch(() => "") : "";
  check("file?edit opens the app's editor on that file (the Notes widget)", ed === 1 && txt.includes("# notes"), JSON.stringify([ed, txt]));
  check("…and the address no longer carries ?edit", !pg.url().includes("edit"), pg.url());
  await pg.keyboard.press("Escape");
  await pg.goto(`${BASE}/?h`, { waitUntil: "domcontentloaded", timeout: 20000 });
  let cp = 0;
  for (let i = 0; i < 30 && !cp; i++) { await settle(200); cp = await pg.locator(".cp-panel").count(); }
  check("?h opens the app's control panel", cp === 1);
  await pg.keyboard.press("Escape");
  check("these produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- API tokens (control panel)
// Signed in (the `tok` account the smoke server has, through the app's ?pw= link), the
// "tokens" tab makes a token; the token reads a file by itself (Bearer, no cookie, no pw);
// the nginx gate says yes; revoked, both say no. docs/TOKENS.md.
{
  // its own context: the ?pw= sign-in must not leak into later steps, and the requests made
  // with the token go from node (a revoked token's 401 is expected, not a page error)
  const tctx = await b.newContext();
  const tp = await tctx.newPage();
  const errs = [];
  tp.on("pageerror", (e) => errs.push(String(e).slice(0, 180)));
  writeFileSync(join(DATA, "tok-file.txt"), "token test");
  await tp.goto(`${BASE}/files/?pw=tokpassword`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1500);
  await tp.locator("button[title^='control panel' i]").click();
  await tp.locator(".cp-nav .cp-navbtn", { hasText: "API tokens" }).click();
  await tp.locator(".tok-form input").first().fill("smoke script");
  await tp.locator(".tok-form .chip", { hasText: "read + upload" }).click();
  await tp.locator(".tok-form .chip", { hasText: "30 days" }).click();
  await tp.locator(".tok-form button.primary").click();
  let tok = "";
  for (let i = 0; i < 20 && !tok; i++) { await settle(150); tok = await tp.locator(".tok-secret input").inputValue().catch(() => ""); }
  check("the tokens tab makes a token and shows it once", /^fpt_[0-9a-f]{12}_/.test(tok), tok.slice(0, 20));
  const use = async (path) => {
    const r = await fetch(`${BASE}${path}`, { headers: { Authorization: "Bearer " + tok } });
    return [r.status, r.ok ? await r.text() : ""];
  };
  check("the token reads a file on its own (Bearer, no cookie)", JSON.stringify(await use("/files/tok-file.txt")) === JSON.stringify([200, "token test"]));
  check("the nginx gate accepts it", (await use("/.cpr/auth"))[0] === 204);
  check("it is listed with its access and expiry",
        (await tp.locator(".tok-tbl tr", { hasText: "smoke script" }).textContent()).includes("read + upload"));
  tp.once("dialog", (d) => d.accept());
  await tp.locator(".tok-tbl tr", { hasText: "smoke script" }).locator("button", { hasText: "revoke" }).click();
  await settle(600);
  check("revoked: gone from the list, and the gate and the file say no",
        (await tp.locator(".tok-tbl tr", { hasText: "smoke script" }).count()) === 0 &&
        (await use("/.cpr/auth"))[0] === 401 && (await use("/files/tok-file.txt"))[0] === 401);
  await tp.keyboard.press("Escape");
  check("the tokens tab produced no JS errors", errs.length === 0, errs.join(" | "));
  await tctx.close();
}

// ---------------------------------------------------------------- the player's sound panel
// lib/FxPanel.svelte + lib/afx.svelte.js (equalizer, leveller, skip silence through Web Audio),
// the clipboard buttons, and the conversion settings (flac converted by default, as upstream).
// The leveller's meter moving is the proof the music really flows through the graph (a broken
// graph is silent: no gain reduction); skip silence must cross a 3 s gap well within 3 s.
{
  let made = false;
  const name = "sound-" + randomBytes(2).toString("hex");
  const dir = join(DATA, name);
  try {
    mkdirSync(dir);
    const ff = (args, out) => execFileSync("ffmpeg", ["-v", "error", ...args, "-y", join(dir, out)]);
    ff(["-f", "lavfi", "-i", "sine=f=440:d=6,volume=6"], "a tone.wav"); // loud: about −2.5 dBFS
    ff(["-f", "lavfi", "-i", "aevalsrc=0:d=3", "-f", "lavfi", "-i", "sine=f=440:d=3",
        "-filter_complex", "[0][1]concat=n=2:v=0:a=1", "-ar", "44100"], "b gap.wav");
    ff(["-f", "lavfi", "-i", "sine=f=330:d=6"], "c x.flac");
    ff(["-f", "lavfi", "-i", "sine=f=550:d=6"], "d tone.wav");
    made = true;
  } catch (e) {
    console.log("  skip sound panel step (no ffmpeg):", String(e).slice(0, 120));
  }
  if (made) {
    const p0 = since();
    await ctx.grantPermissions(["clipboard-read", "clipboard-write"], { origin: BASE }).catch(() => {});
    await pg.goto(`${BASE}/files/${name}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
    await settle(2000);
    const play = async (n) => {
      // (the sound panel may lie over the card)
      await pg.locator(".card", { hasText: n }).first().dispatchEvent("click");
      let s = await barState();
      for (let i = 0; i < 20 && !(s?.title === n && s.playing); i++) { await settle(150); s = await barState(); }
      return s;
    };
    const secs = (t) => { const [m, ss] = String(t || "0:0").split(":").map(Number); return m * 60 + ss; };
    await play("a tone.wav");
    await pg.locator(".player .pl-fx-btn").click();
    await settle(300);
    check("the bar's sliders button opens the sound panel", (await pg.locator(".fx-panel").count()) === 1);
    await pg.locator(".fx-panel .fx-sw", { hasText: "volume leveller" }).locator("input").check();
    let red = 0;
    for (let i = 0; i < 15 && red < 1; i++) {
      await settle(200);
      red = parseFloat(((await pg.locator(".fx-meter").textContent().catch(() => "")) || "").replace("−", "")) || 0;
    }
    check("the leveller turns a loud track down (the sound goes through Web Audio)", red >= 1, `reduction ${red} dB`);
    await pg.locator(".fx-panel .chip", { hasText: "bass" }).click();
    await settle(300);
    const t1 = secs((await barState())?.time);
    await settle(1300);
    const e1 = await barState();
    check("an equalizer preset switches it on; the music goes on",
          (await pg.locator(".fx-panel .fx-sw", { hasText: "equalizer" }).locator("input").isChecked()) &&
          (await pg.locator(".player .pl-fx-btn.on").count()) === 1 && e1?.playing && secs(e1.time) > t1, JSON.stringify(e1));
    // skip silence, looking at the first half of each track (the default 5 % is too short here)
    await pg.locator(".fx-panel .fx-more", { hasText: "what counts as silence" }).locator("summary").click();
    const start = pg.locator(".fx-panel .fx-grid label", { hasText: "in the first" }).locator("input");
    await start.fill("50");
    await start.dispatchEvent("change");
    await pg.locator(".fx-panel .fx-sw", { hasText: "skip silence" }).locator("input").check();
    await play("b gap.wav");
    await settle(1500);
    const g = await barState();
    check("skip silence crosses a 3 s silent start in well under 3 s", g?.title === "b gap.wav" && secs(g.time) >= 3, JSON.stringify(g));
    await play("d tone.wav");
    await settle(1500);
    await pg.waitForFunction(() => [...document.querySelectorAll("audio")].some((a) => a.duration > 5), null, { timeout: 15000 }).catch(() => {});
    const d = await barState();
    check("…and leaves sound alone (a tone plays at normal speed)", d?.title === "d tone.wav" && secs(d.time) <= 2, JSON.stringify(d));
    await pg.locator(".fx-panel button", { hasText: "copy track info" }).click();
    await settle(300);
    const clip = await pg.evaluate(() => navigator.clipboard.readText().catch(() => ""));
    const shown = (await pg.locator(".fx-copied").textContent().catch(() => "")) || "";
    check("copy track info: an np line with the time", /^np: d tone\.wav \[0:0\d\/0:06\]$/i.test(clip) || /^np: d tone/i.test(shown), JSON.stringify([clip, shown]));
    await pg.locator(".fx-panel button", { hasText: "copy as m3u" }).click();
    await settle(300);
    const m3u = await pg.evaluate(() => navigator.clipboard.readText().catch(() => ""));
    check("copy as m3u: a playlist entry with the track's address",
          m3u.startsWith("#EXTM3U\n#EXTINF:6,d tone.wav\n") && m3u.includes(`/files/${name}/d%20tone.wav`), JSON.stringify(m3u));
    // everything off: the elements stay wired to Web Audio, which now passes the sound straight on
    for (const sw of ["equalizer", "volume leveller", "skip silence"])
      await pg.locator(".fx-panel .fx-sw", { hasText: sw }).locator("input").uncheck();
    await settle(200);
    const t2 = secs((await barState())?.time);
    await settle(1200);
    const o = await barState();
    check("all effects off: the music goes on", o?.playing && secs(o.time) > t2 && (await pg.locator(".player .pl-fx-btn.on").count()) === 0, JSON.stringify(o));
    await pg.locator(".fx-panel .pl-btn[title='close' i]").click();
    // flac plays converted by default (upstream's ac_flac); "play the original" in settings
    const f = await play("c x.flac");
    check("flac plays converted by default", /converted/i.test(f?.sub || ""), JSON.stringify(f));
    await pg.locator(".user-btn").click();
    await pg.locator("button[title='settings (this browser)' i]").click();
    await stArea(pg, "audio");
    await stRow(pg, "flac / wav").locator(".switch").click(); // on (convert) → off (the original)
    await stClose(pg);
    await play("a tone.wav");
    const f2 = await play("c x.flac");
    check("…and as the original when the setting says so", f2?.title === "c x.flac" && !/converted/i.test(f2?.sub || ""), JSON.stringify(f2));
    await pg.evaluate(() => { localStorage.removeItem("cpp-afx"); localStorage.removeItem("cpp-settings"); });
    await pg.locator(".player .pl-btn[title^='stop and close' i]").click();
    check("the sound panel produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
  }
}

// ---------------------------------------------------------------- video as audio only
// The Lightbox's "audio only" switch: the sound of a video through the server's transcode
// (upstream gt_vau), remembered, and "show video" brings the picture back.
{
  let made = false;
  const dir = join(DATA, "vau-" + randomBytes(2).toString("hex"));
  try {
    mkdirSync(dir);
    execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=d=3:s=160x120", "-f", "lavfi", "-i", "sine=d=3",
      "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", "-y", join(dir, "clip.mp4")]);
    made = true;
  } catch (e) {
    console.log("  skip video-as-audio step (no ffmpeg with x264):", String(e).slice(0, 120));
  }
  if (made) {
    const p0 = since();
    await pg.goto(`${BASE}/files/${dir.split("/").pop()}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
    await settle(2000);
    await pg.locator(".card", { hasText: "clip.mp4" }).first().click();
    await settle(1000);
    const hadVideo = await pg.locator(".lb-video video").count();
    await pg.locator(".lb-playas button", { hasText: "audio only" }).click();
    let st = {};
    for (let i = 0; i < 40; i++) {
      await settle(250);
      st = await pg.evaluate(() => {
        const a = document.querySelector(".lb-audio audio");
        return a ? { src: a.currentSrc || a.src, ready: a.readyState, err: a.error && a.error.code, video: !!document.querySelector(".lb-video video") } : {};
      });
      if (st.ready >= 1 || st.err) break;
    }
    check("a video plays as audio only through the transcode",
          hadVideo === 1 && /[?&]th=(opus|owa|mp3)/i.test(st.src || "") && st.ready >= 1 && !st.err && !st.video,
          JSON.stringify({ hadVideo, ...st }));
    await pg.locator(".lb-playas button", { hasText: "video" }).click();
    await settle(500);
    check("show video brings the picture back", (await pg.locator(".lb-video video").count()) === 1);
    check("video as audio produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
    await pg.keyboard.press("Escape");
  }
}

// ---------------------------------------------------------------- settings and selection
// The settings panel (theme, sort, UTC) applies at once and survives a reload; the bulk bar's
// "invert" selects exactly the unselected entries.
{
  const p0 = since();
  await pg.goto(`${BASE}/files/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1500);
  await pg.locator(".user-btn").click();
  await pg.locator('button[title="settings (this browser)" i]').click();
  await stRow(pg, "colours").locator("button", { hasText: "light" }).click();
  const light = await pg.evaluate(() => [document.documentElement.dataset.theme, getComputedStyle(document.body).backgroundColor]);
  await stRow(pg, "colours").locator("button", { hasText: "dark" }).click();
  const dark = await pg.evaluate(() => [document.documentElement.dataset.theme, getComputedStyle(document.body).backgroundColor]);
  check("the theme setting switches the palette", light[0] === "light" && dark[0] === "dark" && light[1] !== dark[1], JSON.stringify({ light, dark }));
  await stArea(pg, "browsing");
  await stRow(pg, "folders").locator(".switch").click(); // first → mixed with files
  await stClose(pg);
  await pg.reload({ waitUntil: "domcontentloaded" });
  await settle(1500);
  const kept = await pg.evaluate(() => [document.documentElement.dataset.theme, JSON.parse(localStorage.getItem("cpp-settings")).dirsFirst]);
  check("settings survive a reload", kept[0] === "dark" && kept[1] === false, JSON.stringify(kept));
  await pg.evaluate(() => localStorage.removeItem("cpp-settings"));
  await pg.reload({ waitUntil: "domcontentloaded" });
  await settle(1500);

  // right-click: the app's menu by default; Shift+right-click and the setting "the browser's
  // menu" leave it to the browser (no .ctx; the browser's own menu is not in the DOM)
  const menuAfter = async (opts) => {
    await pg.locator(".card").first().click({ button: "right", ...opts });
    await settle(250);
    const n = await pg.locator(".ctx").count();
    await pg.keyboard.press("Escape");
    await settle(150);
    return n;
  };
  const own = await menuAfter({});
  const shifted = await menuAfter({ modifiers: ["Shift"] });
  await pg.locator(".user-btn").click();
  await pg.locator('button[title="settings (this browser)" i]').click();
  await stArea(pg, "browsing");
  await stRow(pg, "right-click").locator(".switch").click(); // this app's menu → the browser's
  await stClose(pg);
  const off = await menuAfter({});
  check("right-click: own menu, Shift and the setting give the browser's", own === 1 && shifted === 0 && off === 0, JSON.stringify({ own, shifted, off }));
  await pg.evaluate(() => localStorage.removeItem("cpp-settings"));
  await pg.reload({ waitUntil: "domcontentloaded" });
  await settle(1500);

  const cards = pg.locator(".card");
  const n = await cards.count();
  await cards.nth(0).click({ modifiers: ["Control"] });
  await settle(300);
  await pg.locator(".bulkbar .bb-btn", { hasText: "invert" }).click();
  await settle(300);
  const count = await pg.locator(".bb-count").textContent();
  check("invert selects the others", n > 1 && count.trim() === `${n - 1} selected`, `${n} entries, bar says "${count}"`);
  await pg.keyboard.press("Escape");
  check("settings and selection produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- batch rename
// Several selected files renamed with a regex and capture groups, through the server; the
// preview shows the new names first.
{
  const p0 = since();
  const dir = join(DATA, "ren-" + randomBytes(2).toString("hex"));
  mkdirSync(dir);
  for (const n of ["IMG_0001.txt", "IMG_0002.txt", "IMG_0003.txt"]) writeFileSync(join(dir, n), n);
  await pg.goto(`${BASE}/files/${dir.split("/").pop()}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1500);
  await pg.keyboard.press("Control+a");
  await settle(300);
  await pg.locator(".bulkbar .bb-btn", { hasText: "rename" }).click();
  await pg.locator('.br-panel input[placeholder^="find" i]').fill("^img_(\\d+)");
  await pg.locator('.br-panel input[placeholder^="replace" i]').fill("photo-$1");
  const preview = await pg.locator(".br-table tbody tr td:nth-child(2)").allTextContents();
  // keep these settings as a preset
  await pg.locator(".br-presets .btn", { hasText: "save…" }).click();
  await pg.locator('.br-presets input[placeholder="preset name" i]').fill("img to photo");
  await pg.locator(".br-presets .btn.primary", { hasText: "save" }).click();
  await pg.locator(".br-panel .dlg-btns .btn.primary").click();
  await settle(1500);
  const names = readdirSync(dir).sort();
  check("batch rename previews and renames with capture groups",
        JSON.stringify(names) === JSON.stringify(["photo-0001.txt", "photo-0002.txt", "photo-0003.txt"]) && preview[0] === "photo-0001.txt",
        JSON.stringify({ preview, names }));
  // the preset comes back in a new dialog and fills the fields
  await pg.keyboard.press("Control+a");
  await settle(300);
  await pg.locator(".bulkbar .bb-btn", { hasText: "rename" }).click();
  await pg.locator('.br-presets select').selectOption("img to photo");
  const back = [await pg.locator('.br-panel input[placeholder^="find" i]').inputValue(), await pg.locator('.br-panel input[placeholder^="replace" i]').inputValue()];
  check("a saved rename preset fills the dialog again", back[0] === "^img_(\\d+)" && back[1] === "photo-$1", JSON.stringify(back));
  await pg.locator(".br-panel .dlg-btns .btn", { hasText: "cancel" }).click();
  check("batch rename produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- PDF viewer
// PDFs open in the built-in PDFium viewer (PdfViewer.svelte), not an <iframe>: phones show
// nothing for an iframed PDF. The page must be drawn (a canvas wider than its default 300 px).
{
  const p0 = since();
  const dir = join(DATA, "pdf-" + randomBytes(2).toString("hex"));
  mkdirSync(dir);
  const body = ["%PDF-1.4"], offs = [];
  const objs = ["<</Type/Catalog/Pages 2 0 R>>", "<</Type/Pages/Kids[3 0 R]/Count 1>>",
    "<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>",
    "<</Length 39>>stream\nBT /F1 48 Tf 72 700 Td (Smoke) Tj ET\nendstream", "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>"];
  let pdf = body[0] + "\n";
  objs.forEach((o, i) => { offs.push(pdf.length); pdf += `${i + 1} 0 obj\n${o}\nendobj\n`; });
  const xref = pdf.length;
  pdf += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n` + offs.map((o) => String(o).padStart(10, "0") + " 00000 n \n").join("");
  pdf += `trailer<</Size ${objs.length + 1}/Root 1 0 R>>\nstartxref\n${xref}\n%%EOF\n`;
  writeFileSync(join(dir, "smoke.pdf"), pdf);
  // the built-in viewer is a setting; the browser's own is the default
  await pg.evaluate(() => localStorage.setItem("cpp-settings", JSON.stringify({ ...JSON.parse(localStorage.getItem("cpp-settings") || "{}"), pdfEngine: "pdfium" })));
  await pg.goto(`${BASE}/files/${dir.split("/").pop()}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1500);
  await pg.locator(".card", { hasText: "smoke.pdf" }).first().click();
  let st = {};
  for (let i = 0; i < 40; i++) {
    await settle(250);
    st = await pg.evaluate(() => ({ n: document.querySelector(".pdf-n")?.textContent, w: document.querySelector(".pdf-page")?.width, iframe: !!document.querySelector("iframe.lb-pdf") }));
    if (st.w > 300 || st.iframe) break;
  }
  check("a PDF is drawn by the built-in viewer", st.n === "1 / 1" && st.w > 300 && !st.iframe, JSON.stringify(st));
  check("PDF viewer produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
  await pg.keyboard.press("Escape");
}

// ---------------------------------------------------------------- photos the browser cannot show
// A TIFF (Chromium has no decoder) shows the server's preview (`?th=wf3`) with a note; a corrupt
// JPEG, which the server cannot convert either, gets the "cannot be shown" panel instead of a
// broken-image icon.
{
  const dir = join(DATA, "img-" + randomBytes(2).toString("hex"));
  let made = false;
  try {
    mkdirSync(dir);
    execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=640x480:d=1", "-frames:v", "1", "-y", join(dir, "scan.tif")]);
    writeFileSync(join(dir, "broken.jpg"), randomBytes(3000));
    made = true;
  } catch (e) {
    console.log("  skip undecodable-photo step (no ffmpeg):", String(e).slice(0, 120));
  }
  if (made) {
    const p0 = since();
    const st = () => pg.evaluate(() => ({ conv: !!document.querySelector(".lb-img-conv"), fail: !!document.querySelector(".lightbox .lb-fail"), src: document.querySelector(".lightbox img.lb-media")?.getAttribute("src"), w: document.querySelector(".lightbox img.lb-media")?.naturalWidth }));
    await pg.goto(`${BASE}/files/${dir.split("/").pop()}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
    await settle(1500);
    await pg.locator(".card", { hasText: "scan.tif" }).first().click();
    let a = {};
    for (let i = 0; i < 40 && !(a.conv && a.w > 0); i++) { await settle(250); a = await st(); }
    check("a TIFF shows the server's preview", a.conv && /th=wf3/.test(a.src || "") && a.w > 300, JSON.stringify(a));
    await pg.keyboard.press("Escape");
    await settle(300);
    await pg.locator(".card", { hasText: "broken.jpg" }).first().click();
    let c = {};
    for (let i = 0; i < 40 && !c.fail; i++) { await settle(250); c = await st(); }
    check("a photo nothing can decode says so", c.fail, JSON.stringify(c));
    // the server's 404 for the broken preview is expected; only JS errors count
    check("undecodable photos produced no JS errors", newProblems(p0).filter((x) => !/404/.test(x)).length === 0, newProblems(p0).join(" | "));
    await pg.keyboard.press("Escape");
  }
}

// ---------------------------------------------------------------- swiping through photos
// The next photo is loaded while the current one is looked at, so going on shows it at once from
// the cache (one request for it in all); a video gets the server's frame as its poster.
{
  const dir = join(DATA, "album-" + randomBytes(2).toString("hex"));
  let made = false;
  try {
    mkdirSync(dir);
    for (const n of ["a", "b", "c"]) execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", "testsrc=s=800x600:d=1", "-frames:v", "1", "-y", join(dir, n + ".jpg")]);
    made = true;
  } catch (e) {
    console.log("  skip photo-preload step (no ffmpeg):", String(e).slice(0, 120));
  }
  if (made) {
    const p0 = since();
    const seen = [];
    const onReq = (r) => { if (/\/b\.jpg$/.test(r.url())) seen.push(r.url()); };
    pg.on("request", onReq);
    await pg.goto(`${BASE}/files/${dir.split("/").pop()}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
    await settle(1500);
    await pg.locator(".card", { hasText: "a.jpg" }).first().click();
    await settle(1500);
    const before = seen.length;
    await pg.keyboard.press("ArrowRight");
    await settle(800);
    pg.off("request", onReq);
    const shown = await pg.evaluate(() => { const i = document.querySelector(".lightbox img.lb-media"); return !!i && i.complete && i.naturalWidth > 0 && /b\.jpg$/.test(i.getAttribute("src")); });
    check("the next photo is loaded before it is asked for", before === 1 && seen.length === 1 && shown, JSON.stringify({ before, total: seen.length, shown }));
    await pg.keyboard.press("Escape");
    check("photo preloading produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
  }
}

// ---------------------------------------------------------------- touch gestures over a PDF (phone)
// The lightbox's swipe-down-to-close and swipe-sideways-for-next must not take over a drag that
// scrolls the PDF: scrolling a PDF back up closed the lightbox, and panning a zoomed PDF changed
// the file. A phone context, touches sent through CDP.
{
  const dir = join(DATA, "pdft-" + randomBytes(2).toString("hex"));
  mkdirSync(dir);
  const n = 8, offs = [];
  const objs = ["<</Type/Catalog/Pages 2 0 R>>",
    `<</Type/Pages/Kids[${[...Array(n).keys()].map((i) => `${4 + i} 0 R`).join(" ")}]/Count ${n}>>`,
    "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>"];
  // page 1 has three links: to page 5, to a web address, and a javascript: one that must be dropped
  const annots = "/Annots[<</Type/Annot/Subtype/Link/Rect[72 560 300 600]/Border[0 0 0]/Dest[8 0 R/Fit]>> " +
    "<</Type/Annot/Subtype/Link/Rect[72 500 300 540]/Border[0 0 0]/A<</S/URI/URI(https://example.org/)>>>> " +
    "<</Type/Annot/Subtype/Link/Rect[72 440 300 480]/Border[0 0 0]/A<</S/URI/URI(javascript:alert\\(1\\))>>>>]";
  for (let i = 0; i < n; i++) objs.push(`<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents ${4 + n + i} 0 R/Resources<</Font<</F1 3 0 R>>>>${i === 0 ? annots : ""}>>`);
  for (let i = 0; i < n; i++) { const t = `BT /F1 48 Tf 72 700 Td (Page ${i + 1}) Tj ET`; objs.push(`<</Length ${t.length}>>stream\n${t}\nendstream`); }
  let pdf = "%PDF-1.4\n";
  objs.forEach((o, i) => { offs.push(pdf.length); pdf += `${i + 1} 0 obj\n${o}\nendobj\n`; });
  const xref = pdf.length;
  pdf += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n` + offs.map((o) => String(o).padStart(10, "0") + " 00000 n \n").join("");
  pdf += `trailer<</Size ${objs.length + 1}/Root 1 0 R>>\nstartxref\n${xref}\n%%EOF\n`;
  writeFileSync(join(dir, "long.pdf"), pdf);
  writeFileSync(join(dir, "other.pdf"), pdf);
  const pctx = await b.newContext(devices["Pixel 7"]);
  await pctx.addInitScript(() => localStorage.setItem("cpp-settings", JSON.stringify({ pdfEngine: "pdfium" })));
  const pp = await pctx.newPage();
  const perr = [];
  pp.on("pageerror", (e) => perr.push(e.message));
  const cdp = await pctx.newCDPSession(pp);
  const tp = (type, x, y) => cdp.send("Input.dispatchTouchEvent", { type, touchPoints: type === "touchEnd" ? [] : [{ x, y }] });
  const drag = async (x0, y0, x1, y1) => {
    await tp("touchStart", x0, y0);
    for (let i = 1; i <= 8; i++) { await tp("touchMove", x0 + ((x1 - x0) * i) / 8, y0 + ((y1 - y0) * i) / 8); await pp.waitForTimeout(16); }
    await tp("touchEnd");
    await pp.waitForTimeout(800);
  };
  const st = () => pp.evaluate(() => ({ open: !!document.querySelector(".lightbox"), sc: document.querySelector(".pdf-scroll")?.scrollTop, left: document.querySelector(".pdf-scroll")?.scrollLeft, name: document.querySelector(".lb-title, .lb-name")?.textContent?.trim() }));
  await pp.goto(`${BASE}/files/${dir.split("/").pop()}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await pp.waitForTimeout(1500);
  await pp.locator(".card", { hasText: "long.pdf" }).first().click();
  await pp.waitForTimeout(2500);
  // from the middle of the file: at its top the same drag closes the viewer, as it should
  await pp.waitForFunction(() => { const s = document.querySelector(".pdf-scroll"); if (s) s.scrollTop = 1500; return s?.scrollTop === 1500; }, null, { timeout: 20000 });
  await pp.waitForTimeout(400);
  await drag(200, 300, 200, 650);
  const up = await st();
  check("dragging a PDF back up scrolls it (does not close the lightbox)", up.open && up.sc < 1500 && up.sc > 0, JSON.stringify(up));
  await pp.locator(".pdf-bar button", { hasText: "+" }).click();
  await pp.locator(".pdf-bar button", { hasText: "+" }).click();
  await pp.waitForTimeout(500);
  await drag(300, 500, 60, 500);
  const pan = await st();
  check("dragging a zoomed PDF sideways pans it (does not change file)", pan.open && pan.left > 0 && pan.name === "long.pdf", JSON.stringify(pan));
  await pp.evaluate(() => (document.querySelector(".pdf-scroll").scrollTop = 0));
  await pp.waitForTimeout(300);
  await drag(200, 300, 200, 650);
  check("a PDF at its top still closes with a swipe down", !(await st()).open);
  // find and the text layer (same PDF: each page says "Page N")
  await pp.locator(".card", { hasText: "long.pdf" }).first().click(); // the swipe down above closed it
  await pp.waitForSelector(".pdf-text span", { state: "attached", timeout: 20000 }).catch(() => {}); // it follows the picture
  const text = await pp.evaluate(() => [...document.querySelectorAll(".pdf-text span")].map((x) => x.textContent));
  check("a PDF page has a selectable text layer", text.some((t) => /Page 1\b/.test(t)), JSON.stringify(text.slice(0, 4)));
  await pp.locator('.pdf-bar button[title^="find" i]').click();
  await pp.locator(".pdf-find input").fill("Page 7");
  await pp.keyboard.press("Enter");
  let fn = "";
  for (let i = 0; i < 20 && !/\d+ \/ \d+/.test(fn); i++) { await pp.waitForTimeout(200); fn = await pp.locator(".pdf-find-n").innerText(); }
  await pp.waitForTimeout(400);
  const at = await pp.locator(".pdf-n").innerText();
  const links = await pp.evaluate(() => [...document.querySelectorAll('.pdf-pg[data-page="0"] .pdf-link')].map((a) => a.getAttribute("href")));
  check("PDF links: to a page and to an address; javascript: dropped",
        links.length === 2 && links.includes("#") && links.includes("https://example.org/"), JSON.stringify(links));
  check("find in a PDF: one match, shown and scrolled to", fn.trim() === "1 / 1" && at.startsWith("7 /") && (await pp.locator(".pdf-hit.cur").count()) === 1, `${fn} at ${at}`);
  // two fingers zoom the document (they zoomed the whole page, toolbar and all)
  const pct = () => pp.evaluate(() => [...document.querySelectorAll(".pdf-bar button")].map((x) => x.textContent.trim()).find((t) => /^\d+%$/.test(t)));
  const two = (type, pts) => cdp.send("Input.dispatchTouchEvent", { type, touchPoints: pts.map(([x, y], id) => ({ x, y, id })) });
  const z0 = await pct();
  await two("touchStart", [[166, 500], [246, 500]]);
  for (let i = 1; i <= 10; i++) { await two("touchMove", [[166 - i * 8, 500], [246 + i * 8, 500]]); await pp.waitForTimeout(30); }
  await two("touchEnd", []);
  await pp.waitForTimeout(600);
  const z1 = await pct(), pageScale = await pp.evaluate(() => visualViewport.scale);
  check("PDF on a phone: two fingers zoom the document, not the page", parseInt(z1) > parseInt(z0) * 2 && pageScale === 1, JSON.stringify({ z0, z1, pageScale }));
  check("touch gestures produced no JS errors", perr.length === 0, perr.join(" | "));
  await pctx.close();
}

// ---------------------------------------------------------------- folder documents
// README / .epilogue.html are written by uploaders: they must show, and must not run anything
// in the app's origin.
{
  const p0 = since();
  const dir = join(DATA, "docs-" + randomBytes(2).toString("hex"));
  mkdirSync(dir);
  writeFileSync(join(dir, "PREADME.md"), // top slot (the epilogue takes the README slot, as upstream)
    "# Docs preadme\n\n<img src=x onerror=\"window.__pwned='readme'\">\n\n[js](javascript:window.__pwned='link')\n");
  writeFileSync(join(dir, ".epilogue.html"),
    "<p id=ep>epilogue here</p><script>try{parent.__pwned='logue:'+parent.document.title}catch(e){document.getElementById('ep').textContent='epilogue sandboxed'}</script>");
  await pg.goto(`${BASE}/files/${dir.split("/").pop()}/`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(2500);
  const h1 = await pg.locator(".readme h1").first().innerText().catch(() => "");
  check("PREADME renders inline", h1.includes("Docs preadme"), h1 || "(no .readme h1)");
  const shown = await pg.locator(".readme").first().innerText().catch(() => "");
  check("raw HTML in the PREADME is shown as text", shown.includes("onerror"), shown.slice(0, 120));
  const frame = pg.frameLocator("iframe.logue");
  const ep = await frame.locator("#ep").innerText({ timeout: 5000 }).catch(() => "");
  check("epilogue renders in its iframe, sandboxed", ep === "epilogue sandboxed", ep || "(no iframe content)");
  check("nothing ran in the app", (await pg.evaluate(() => window.__pwned ?? "")) === "",
        await pg.evaluate(() => String(window.__pwned)));
  check("folder documents produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
  await pg.goto(`${BASE}/?root=files`, { waitUntil: "domcontentloaded", timeout: 20000 });
  await settle(1500);
}

// ---------------------------------------------------------------- upload
// The real thing: drive the actual file input the toolbar uses.
{
  const p0 = since();
  const name = "ui-upload-" + Math.random().toString(16).slice(2, 8) + ".bin";
  const body = Buffer.from("ui smoke payload " + name.repeat(200));
  const input = pg.locator('input[type="file"]').first();
  await input.setInputFiles({ name, mimeType: "application/octet-stream", buffer: body });
  // wait for the queue to report completion rather than sleeping blindly
  let done = false;
  for (let i = 0; i < 40; i++) {
    await pg.waitForTimeout(500);
    const txt = await pg.locator(".upq").innerText().catch(() => "");
    if (/uploaded|done/i.test(txt) && !/uploading/i.test(txt)) { done = true; break; }
  }
  check("upload through the UI completes", done);
  check("upload produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));

  // the file must exist on the server with the right bytes
  const onDisk = join(DATA, name);
  const ok = existsSync(onDisk) && Buffer.compare(readFileSync(onDisk), body) === 0;
  check("uploaded file is byte-identical on the server", ok, onDisk);

  // and it must not have taken the non-resumable fallback path
  const fell = await pg.locator(".upq-fallback").count();
  check("upload used up2k, not the bput fallback", fell === 0, `fallback badges=${fell}`);
}

// ---------------------------------------------------------------- big upload
// Many chunks, stitched POSTs, and a chunk that occurs twice (first and last): the browser's own
// XHR, Blob slicing and crypto.subtle, not the Node shims of up2k-test.mjs.
{
  const p0 = since();
  const name = "ui-big-" + Math.random().toString(16).slice(2, 8) + ".bin";
  const twice = randomBytes(1 << 20);
  const parts = [twice];
  for (let i = 0; i < 39; i++) parts.push(randomBytes(1 << 20));
  parts.push(twice, randomBytes(12345));
  const body = Buffer.concat(parts);
  const input = pg.locator('input[type="file"]').first();
  // 41 MiB through the devtools protocol: it took over 30 s once on a loaded machine (a crash
  // of the whole run), so this step gets more time than the default
  await input.setInputFiles({ name, mimeType: "application/octet-stream", buffer: body }, { timeout: 120000 });
  const onDisk = join(DATA, name);
  let ok = false;
  for (let i = 0; i < 180 && !ok; i++) {
    await pg.waitForTimeout(500);
    ok = existsSync(onDisk) && statSync(onDisk).size === body.length &&
      !existsSync(onDisk + ".PARTIAL") && Buffer.compare(readFileSync(onDisk), body) === 0;
  }
  check("41 MiB upload through the UI is byte-identical on the server", ok, onDisk);
  check("big upload produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
  const fell = await pg.locator(".upq-fallback").count();
  check("big upload used up2k, not the bput fallback", fell === 0, `fallback badges=${fell}`);
}

// ---------------------------------------------------------------- mkdir
{
  const p0 = since();
  const dir = "smoke-dir-" + Math.random().toString(16).slice(2, 6);
  pg.once("dialog", (d) => d.accept(dir));        // in case it uses window.prompt
  await pg.locator(".newsplit > .btn").click();
  await pg.locator("button", { hasText: /new folder/i }).first().click();
  await settle(600);
  const inp = pg.locator(".dlg-input").first();
  check("new-folder dialog opens with an input", await inp.count() > 0);
  if (await inp.count()) {
    await inp.fill(dir);
    await pg.locator(".dlg-btns button[type=submit]").first().click();
  }
  await settle(1500);
  check("new folder appears on the server", existsSync(join(DATA, dir)), join(DATA, dir));
  check("mkdir produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
}

// ---------------------------------------------------------------- overall
check("no console errors / page exceptions during the whole run",
      problems.length === 0, problems.slice(0, 5).join(" | "));

await b.close();
console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);

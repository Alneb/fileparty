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
//   python3 -m copyparty -i 127.0.0.1 -p 3928 -v <ui>:/:h -v <data>:/files:rwmd --wram
//   node test/ui-smoke.mjs <data-dir> [http://127.0.0.1:3928]

import { chromium } from "playwright-core";
import { chromiumPath } from "./chromium.mjs";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

const DATA = process.argv[2];
const BASE = process.argv[3] || "http://127.0.0.1:3928";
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

// ---------------------------------------------------------------- load
await pg.goto(`${BASE}/?root=files`, { waitUntil: "domcontentloaded", timeout: 20000 });
await settle(2500);
{
  const n = await pg.locator(".card").count();
  check("root listing renders cards", n > 0, `cards=${n}`);
  check("README from the data volume renders",
        (await pg.locator("h1").first().innerText().catch(() => "")).includes("Smoke"),
        await pg.locator("h1").first().innerText().catch(() => "(no h1)"));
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
  const inSub = (await pg.evaluate(() => location.hash)).includes("/sub");
  check("double-click navigates into a folder", inSub, await pg.evaluate(() => location.hash));
  check("navigating into a folder produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));

  // back out via the browser, exercising the hash-driven reload path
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
  const hash = await pg.evaluate(() => location.hash);
  check("rapid in/out navigation settles on a rendered listing", n > 0, `cards=${n} hash=${hash}`);
  check("rapid navigation produced no JS errors", newProblems(p0).length === 0, newProblems(p0).join(" | "));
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

// ---------------------------------------------------------------- mkdir
{
  const p0 = since();
  const dir = "smoke-dir-" + Math.random().toString(16).slice(2, 6);
  pg.once("dialog", (d) => d.accept(dir));        // in case it uses window.prompt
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

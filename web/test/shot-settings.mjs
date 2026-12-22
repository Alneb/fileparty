// Screenshots of the settings panel (and the grid behind it) for review: dark and light, wide
// and phone. Not a test; run against a running fileparty:
//   node test/shot-settings.mjs <out-dir> [http://127.0.0.1:3929]
import { chromium, devices } from "playwright-core";
import { chromiumPath } from "./chromium.mjs";

const OUT = process.argv[2] || ".";
const BASE = process.argv[3] || "http://127.0.0.1:3929";
const b = await chromium.launch({ executablePath: chromiumPath(), args: ["--no-sandbox"] });

async function shot(name, ctxOpts, prep, { dialog = true, area = "" } = {}) {
  const ctx = await b.newContext(ctxOpts);
  const pg = await ctx.newPage();
  await pg.goto(BASE + "/files/");
  await pg.waitForSelector(".grid, .list");
  if (prep) await prep(pg);
  if (dialog) {
    await pg.locator(".user-btn").click();
    await pg.locator("button[title='settings (this browser)']").click();
    await pg.waitForSelector(".settings");
    if (area) await pg.locator(".settings nav .nav", { hasText: area }).click();
  }
  await pg.waitForTimeout(400);
  await pg.screenshot({ path: `${OUT}/${name}.png` });
  console.log(`wrote ${OUT}/${name}.png`);
  await ctx.close();
}

const wide = { viewport: { width: 1400, height: 900 }, deviceScaleFactor: 1 };
await shot("settings-dark", { ...wide, colorScheme: "dark" });
// a couple of changed settings, to show the markers and per-row reset; scrolled to "viewers"
await shot("settings-light-changed", { ...wide, colorScheme: "light" }, async (pg) => {
  await pg.evaluate(() =>
    localStorage.setItem("cpp-settings", JSON.stringify({ tileSize: "l", videoAsAudio: true, uploadPar: 6 })),
  );
  await pg.reload();
  await pg.waitForSelector(".grid, .list");
});
await shot("browse-dark", { ...wide, colorScheme: "dark" }, null, { dialog: false });
await shot("browse-light", { ...wide, colorScheme: "light" }, null, { dialog: false });
const dim = async (pg) => {
  await pg.evaluate(() => localStorage.setItem("cpp-settings", JSON.stringify({ theme: "dim" })));
  await pg.reload();
  await pg.waitForSelector(".grid, .list");
};
await shot("browse-dim", { ...wide, colorScheme: "dark" }, dim, { dialog: false });
await shot("settings-dim", { ...wide, colorScheme: "dark" }, dim);
await shot("settings-uploads", { ...wide, colorScheme: "dark" }, null, { area: "uploads" });
// the search form: folded, then with "more filters" open and a value in it
for (const [name, open] of [["search-form", false], ["search-form-more", true]]) {
  const ctx = await b.newContext({ ...wide, colorScheme: "dark" });
  const pg = await ctx.newPage();
  await pg.goto(BASE + "/files/");
  await pg.waitForSelector(".grid, .list");
  await pg.locator("button[title='search by size, date, path, tags…']").click();
  await pg.locator(".sf-main input").fill("photo");
  if (open) {
    await pg.locator(".sf-more").click();
    await pg.locator(".sf-range input[type=number]").first().fill("1");
  }
  await pg.waitForTimeout(300);
  await pg.screenshot({ path: `${OUT}/${name}.png`, clip: { x: 500, y: 0, width: 900, height: 620 } });
  console.log(`wrote ${OUT}/${name}.png`);
  await ctx.close();
}
// the control panel's areas (the demo server grants admin, so Server shows)
for (const area of ["Activity", "Account", "Server", "API tokens"]) {
  const ctx = await b.newContext({ ...wide, colorScheme: "dark" });
  const pg = await ctx.newPage();
  await pg.goto(BASE + "/files/");
  await pg.waitForSelector(".grid, .list");
  await pg.locator("button[title^='control panel']").click();
  await pg.waitForSelector(".cp-panel");
  await pg.locator(".cp-navbtn", { hasText: area }).click();
  await pg.waitForTimeout(500);
  const name = "cpanel-" + area.toLowerCase().replace(/\s+/g, "-");
  await pg.screenshot({ path: `${OUT}/${name}.png` });
  console.log(`wrote ${OUT}/${name}.png`);
  await ctx.close();
}
await shot("settings-phone", { ...devices["Pixel 7"], colorScheme: "dark" });
await b.close();

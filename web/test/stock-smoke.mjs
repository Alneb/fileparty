// Stock copyparty UI (phase 8) in a real browser: the folder page loads without script errors,
// lists the folder, and every request it makes succeeds.
// usage: STOCK_PW=<a writer's password> node test/stock-smoke.mjs <base-url> <folder-with-a.txt-and-README.md>
//   (e.g. http://127.0.0.1:3942 docs/). The README should contain `<img src=xss-probe onerror="window.__xss=1">` (an XSS probe).
import { chromium } from "playwright-core";
import { homedir } from "node:os";
import { existsSync, readdirSync } from "node:fs";

const [base, folder = ""] = process.argv.slice(2);
if (!base) { console.error("usage: stock-smoke.mjs <base-url> [folder/]"); process.exit(2); }

const pw = homedir() + "/.cache/ms-playwright";
const shells = existsSync(pw) ? readdirSync(pw).filter((d) => d.startsWith("chromium_headless_shell-")).sort() : [];
const exe = [
  ...shells.reverse().map((d) => `${pw}/${d}/chrome-headless-shell-linux64/chrome-headless-shell`),
  "/usr/bin/chromium-browser",
  "/usr/bin/chromium",
].find(existsSync);
if (!exe) { console.error("no chromium found"); process.exit(2); }

let fails = 0;
const ok = (cond, what) => { console.log(`${cond ? "  ok  " : "  FAIL"} ${what}`); if (!cond) fails++; };

const browser = await chromium.launch({ executablePath: exe });
const page = await browser.newPage();
const errors = [];
const bad = [];
page.on("pageerror", (e) => errors.push(String(e.stack || e).split("\n").slice(0, 3).join(" <- ")));
page.on("console", (m) => { if (m.type() === "error") errors.push(m.text()); });
page.on("response", (r) => { if (r.status() >= 400) bad.push(`${r.status()} ${r.url()}`); });

await page.goto(`${base}/${folder}`, { waitUntil: "networkidle" });
const names = await page.$$eval("#files tbody tr td:nth-child(2) a", (as) => as.map((a) => a.textContent.trim()));
ok(names.includes("a.txt") && names.includes("README.md"), `file list rendered (${names.join(", ")})`);
ok((await page.title()).length > 0, `title: ${await page.title()}`);
ok(await page.$("#tree, #treeul, #wrap") !== null, "browser chrome present");
const readme = await page.$eval("#epi, #pro, #srv_info", () => true).catch(() => false);
ok(readme, "logue/srv_info elements present");
// navigating inside the app takes the other path: a fresh `?ls` spread through Object.assign
await page.goto(`${base}/`, { waitUntil: "networkidle" });
const dir = folder.replace(/\/$/, "").split("/").pop();
if (dir) {
  await page.click(`#files tbody a[href$="${encodeURIComponent(dir)}/"]`);
  await page.waitForFunction((n) => [...document.querySelectorAll("#files tbody td:nth-child(2) a")]
    .some((a) => a.textContent.trim() === n), "a.txt", { timeout: 5000 }).catch(() => {});
  const after = await page.$$eval("#files tbody tr td:nth-child(2) a", (as) => as.map((a) => a.textContent.trim()));
  ok(after.includes("a.txt"), `navigated into ${dir}/ in-app (${after.join(", ")})`);
}
// markdown: the viewer renders, the editor opens (as a writer: `?pw=` from STOCK_PW), and markup
// inside the markdown cannot run (the stock pages' CSP; the README carries an onerror probe)
// the probe's own effects are expected, not failures: its image 404s and the CSP blocks its handler
const isProbe = (m) => m.includes("xss-probe") || m.includes("inline event handler");
const before = errors.length;
const pwq = process.env.STOCK_PW ? `&pw=${encodeURIComponent(process.env.STOCK_PW)}` : "";
await page.goto(`${base}/${folder}README.md?v${pwq}`, { waitUntil: "networkidle" });
const h1 = await page.$eval("#mtw h1, #mp h1, h1", (e) => e.textContent.trim()).catch(() => "");
ok(h1.length > 0, `markdown viewer rendered a heading (${h1})`);
ok(await page.evaluate(() => window.__xss === undefined), "markup in markdown did not run (viewer)");
const csp = (await page.goto(`${base}/${folder}README.md?edit${pwq}`, { waitUntil: "networkidle" }))
  .headers()["content-security-policy"] || "";
ok(csp.includes("'nonce-"), "stock pages send a nonce CSP");
ok(await page.$("#mt, textarea") !== null, "markdown editor opened");
ok(await page.evaluate(() => window.__xss === undefined), "markup in markdown did not run (editor)");
// the control panel: sign in with its form (STOCK_PW), see the writable volumes, sign out
if (process.env.STOCK_PW) {
  const ctx2 = await browser.newContext();
  const p2 = await ctx2.newPage();
  p2.on("pageerror", (e) => errors.push("cp: " + String(e.stack || e).split("\n").slice(0, 3).join(" <- ")));
  await p2.goto(`${base}/?h`, { waitUntil: "networkidle" });
  ok((await p2.textContent("body")).includes("browse"), "control panel rendered (anonymous)");
  await p2.fill("#lp", process.env.STOCK_PW);
  await Promise.all([p2.waitForLoadState("networkidle"), p2.press("#lp", "Enter")]);
  await p2.waitForTimeout(500);
  await p2.goto(`${base}/?h`, { waitUntil: "networkidle" });
  const cp = await p2.textContent("body");
  ok(/upload to|you can upload/i.test(cp) || cp.includes("logout"), "signed in through the form (upload volumes / logout shown)");
  const cookies = await ctx2.cookies();
  ok(cookies.some((c) => c.name.startsWith("cppw") && c.httpOnly), "session cookie set, HttpOnly");
  const lo = await p2.$('form input[name="act"][value="logout"]');
  if (lo) {
    await Promise.all([p2.waitForLoadState("networkidle"), p2.$eval('form input[name="act"][value="logout"]', (i) => i.form.submit())]);
    await p2.waitForTimeout(500);
    const after = (await ctx2.cookies()).filter((c) => c.name.startsWith("cppw") && c.value !== "x");
    ok(after.length === 0, "logout cleared the session cookie");
  } else ok(false, "logout form present");
  await ctx2.close();
}
const blocked = errors.slice(before).filter((m) => m.includes("inline event handler")).length;
ok(blocked >= 1, `the CSP blocked the README's inline handler (${blocked}x)`);
for (let i = errors.length - 1; i >= before; i--) if (isProbe(errors[i]) || errors[i].startsWith("Failed to load resource")) errors.splice(i, 1);
for (let i = bad.length - 1; i >= 0; i--) if (bad[i].includes("xss-probe")) bad.splice(i, 1);
ok(errors.length === 0, `no script errors${errors.length ? ": " + errors.slice(0, 5).join(" | ") : ""}`);
ok(bad.length === 0, `no failed requests${bad.length ? ": " + bad.slice(0, 5).join(" | ") : ""}`);

await browser.close();
console.log(fails ? `${fails} FAILED` : "all ok");
process.exit(fails ? 1 : 0);

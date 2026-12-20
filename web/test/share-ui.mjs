// Browser test of the owner's side of shares (session 008): the share dialog (key, perms,
// password, expiry, link, QR) and the control panel's shares tab (list, extend, delete, copy
// link, expired state, owner). Starts its own fileparty like share-password.mjs; screenshots
// go to $SHOTS (default: a temp folder) so a change can be compared before/after.
//
// Run: node test/share-ui.mjs [path/to/fileparty] [port]

import { chromium } from "playwright-core";
import { spawn } from "node:child_process";
import { homedir, tmpdir } from "node:os";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const BIN = process.argv[2] || join(here, "../../target/debug/fileparty");
const PORT = Number(process.argv[3] || 3972);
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

const dir = mkdtempSync(join(tmpdir(), "fp-shareui-"));
const data = join(dir, "root");
mkdirSync(join(data, "docs/sub"), { recursive: true });
writeFileSync(join(data, "docs/a.txt"), "a");
writeFileSync(join(data, "docs/b.txt"), "bb");
writeFileSync(
  join(dir, "t.conf"),
  `[global]\n  hist: ${dir}/hist\n  shr: /share\n  ban-pw: no\n  p: ${PORT}\n[accounts]\n  al: alpw\n[/]\n  ${data}\n  accs:\n    rwmd: al\n`,
);
const srv = spawn(BIN, ["-c", join(dir, "t.conf")], { stdio: "ignore" });
for (let i = 0; i < 100; i++) {
  try { if ((await fetch(`${BASE}/.cpr/health`)).ok) break; } catch {}
  await new Promise((r) => setTimeout(r, 100));
}

const b = await chromium.launch({ executablePath: exe, args: ["--no-sandbox"] });
const ctx = await b.newContext({ viewport: { width: 1100, height: 760 }, permissions: ["clipboard-read", "clipboard-write"] });
const pg = await ctx.newPage();
const problems = [];
// 401: the locked share's first load, on purpose
pg.on("console", (m) => { if (m.type() === "error" && !/\b401\b/.test(m.text())) problems.push(m.text().slice(0, 200)); });
pg.on("pageerror", (e) => problems.push("pageerror: " + String(e).slice(0, 200)));
const shot = (n) => pg.screenshot({ path: join(SHOTS, n + ".png") });
const settle = (ms = 700) => pg.waitForTimeout(ms);

// signed in as al (a navigation with ?pw= opens a session)
await pg.goto(`${BASE}/docs/?pw=alpw`);
await settle(1200);

console.log("== the share dialog, defaults");
await pg.locator(".card:has-text('a.txt')").first().click({ button: "right" });
await pg.locator(".ctx-item:has-text('share')").first().click();
await pg.waitForSelector(".dlg.sh", { timeout: 5000 });
await settle(500); // the dialog fades in
await shot("1-dialog");
const keyVal = await pg.locator(".dlg.sh .sh-keyrow input").inputValue();
await pg.click(".dlg.sh button.primary");
await pg.waitForSelector(".sh-url, .dlg-err", { timeout: 5000 });
await shot("2-created-default");
const err0 = await pg.locator(".dlg-err").innerText().catch(() => "");
const link = await pg.locator(".sh-url a").innerText().catch(() => "");
check("the default share is created", !!link && !err0, err0 || `key field ${JSON.stringify(keyVal)}`);
check("its link is /share/<random 16>/<file>", /\/share\/[A-Za-z0-9]{16}\/a\.txt$/.test(link), link);
check("a QR code is shown", (await pg.locator(".sh-qr svg").count()) === 1);
await pg.click(".sh-url button");
await settle(300);
const clip = await pg.evaluate(() => navigator.clipboard.readText()).catch(() => "");
check("copy puts the link on the clipboard", clip === link, clip);
await pg.click(".dlg.sh .dlg-btns .btn.primary");

console.log("== a weak key is explained, a good one works");
await pg.locator(".card:has-text('sub')").first().click({ button: "right" });
await pg.locator(".ctx-item:has-text('share')").first().click();
await pg.waitForSelector(".dlg.sh");
await pg.fill(".dlg.sh .sh-keyrow input", "photos");
await pg.click(".dlg.sh button.primary");
await settle();
const weak = await pg.locator(".dlg-err").innerText().catch(() => "");
await shot("3-weak-key");
check("a short key is refused with the rule", /12/.test(weak) && /random/.test(weak), weak);
await pg.fill(".dlg.sh .sh-keyrow input", "holiday-pics-2026");
await pg.fill(".dlg.sh input[placeholder='none']", "s3same pw");
await pg.locator(".sh-expnever input").uncheck();
await pg.fill(".sh-expn", "2");
await pg.selectOption(".sh-exp select", "60");
await pg.click(".dlg.sh button.primary");
await pg.waitForSelector(".sh-url", { timeout: 5000 }).catch(() => {});
const l2 = await pg.locator(".sh-url a").innerText().catch(() => "");
check("a chosen key, password and expiry", l2.endsWith("/share/holiday-pics-2026/"), l2);
await pg.click(".dlg.sh .dlg-btns .btn.primary");

console.log("== the control panel's shares tab");
await pg.goto(`${BASE}/?shares`);
await settle(1500);
await shot("4-shares-tab");
const tab = await pg.locator("body").innerText();
check("both shares are listed", tab.includes("holiday-pics-2026") && /[A-Za-z0-9]{16}/.test(tab));
check("the owner is shown", tab.includes("al"));
check("expiry is shown for the expiring one", /\b(1|2) ?h|hour|min/.test(tab), tab.slice(0, 400));

const card = (k) => pg.locator(`.cp-share:has-text('${k}')`);
await card("holiday-pics-2026").locator("button:has-text('copy link')").click();
await settle(300);
const clip2 = await pg.evaluate(() => navigator.clipboard.readText()).catch(() => "");
check("copy link gives the server's share URL", clip2 === `${BASE}/share/holiday-pics-2026/`, clip2);
const before = await card("holiday-pics-2026").locator(".cp-badge.warn, .cp-badge").last().innerText();
await card("holiday-pics-2026").locator("button:has-text('+1d')").click();
await settle(1000);
const after = await card("holiday-pics-2026").locator(".cp-badge").last().innerText();
check("+1d extends it", before !== after && /d left/.test(after), `${before} -> ${after}`);
// expire it (as the API would after its time) and see the expired state
await pg.evaluate(() => fetch("/?eshare=-5000&skey=holiday-pics-2026", { method: "POST" }));
await pg.locator("button.cp-x[title='refresh all panel data']").click();
await settle(1200);
const dead = await card("holiday-pics-2026").innerText();
await shot("5-expired");
check("an expired share says so and how to revive it", /expired: \+1h or \+1d revives it/.test(dead), dead);
await card("holiday-pics-2026").locator("button:has-text('+1h')").click();
await settle(1000);
check("+1h revives it", /h left|m left/.test(await card("holiday-pics-2026").innerText()));
pg.once("dialog", (d) => d.dismiss());
await card("holiday-pics-2026").locator("button:has-text('delete')").click();
await settle(600);
check("delete asks first (dismissed: kept)", (await card("holiday-pics-2026").count()) === 1);
pg.once("dialog", (d) => d.accept());
await card("holiday-pics-2026").locator("button:has-text('delete')").click();
await settle(1000);
check("delete (confirmed) removes it", (await card("holiday-pics-2026").count()) === 0);
await shot("6-after-delete");

console.log("== the owner opens a password share: a visitor like anyone");
const r = await fetch(`${BASE}/?share&pw=alpw`, { method: "POST", headers: { "Content-Type": "text/plain" },
  body: JSON.stringify({ k: "owner-visit-0001", vp: ["/docs/"], perms: ["read"], pw: "pw" }) });
check("created", r.status === 201);
await pg.goto(`${BASE}/share/owner-visit-0001/`);
await pg.waitForSelector(".pw-card", { timeout: 8000 }).catch(() => {});
await shot("7-owner-prompt");
check("the owner gets the prompt too", (await pg.locator(".pw-card").count()) === 1);

check("no console errors or page exceptions", problems.length === 0, problems.join(" | "));
console.log(`screenshots: ${SHOTS}`);
await b.close();
srv.kill();
console.log(`${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);

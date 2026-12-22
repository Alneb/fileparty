// Browser + curl test of account sign-in against a REAL fileparty.
//
// Starts the server itself (it must restart it mid-test), on a throwaway folder with an
// [accounts] config and a `hist`, so sessions persist. Checks: sign in through the form, reload,
// a new tab, a server restart, a wrong password, logout on this device, "log out everywhere"
// from a second browser, `?pw=` and Basic auth with curl, and last (it bans 127.0.0.1) the
// too-many-attempts message. Any console error or page exception fails the run.
//
// Run (web/dist built, fileparty built after it):
//   node test/login-test.mjs /path/to/fileparty [port]

import { chromium } from "playwright-core";
import { homedir, tmpdir } from "node:os";
import { existsSync, readdirSync, mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { spawn, execFileSync } from "node:child_process";
import { join } from "node:path";

const BIN = process.argv[2];
const PORT = Number(process.argv[3] || 3997);
const BASE = `http://127.0.0.1:${PORT}`;
if (!BIN || !existsSync(BIN)) { console.error("usage: node test/login-test.mjs <fileparty binary> [port]"); process.exit(2); }

const pwDir = homedir() + "/.cache/ms-playwright";
const shell = existsSync(pwDir)
  ? readdirSync(pwDir)
      .filter((d) => d.startsWith("chromium_headless_shell-"))
      .map((d) => `${pwDir}/${d}/chrome-headless-shell-linux64/chrome-headless-shell`)
      .find(existsSync)
  : null;
const exe = [shell, "/usr/bin/chromium-browser", "/usr/bin/chromium"].find((p) => p && existsSync(p));
if (!exe) { console.error("no chromium found"); process.exit(2); }

let pass = 0, fail = 0;
const check = (name, ok, detail = "") => {
  if (ok) { pass++; console.log(`  ok   ${name}`); }
  else { fail++; console.log(`  FAIL ${name}${detail ? " — " + detail : ""}`); }
};

// ---- the server ---------------------------------------------------------------
const dir = mkdtempSync(join(tmpdir(), "fp-login-"));
mkdirSync(join(dir, "root/docs"), { recursive: true });
writeFileSync(join(dir, "root/docs/a.txt"), "hello\n");
writeFileSync(join(dir, "t.conf"), `[global]
  p: ${PORT}
  i: 127.0.0.1
  hist: ${dir}/hist
  ban-pw: 4,60,1
[accounts]
  bob: hunter22
  eve: evepw123
[/]
  ${dir}/root
  accs:
    rwmd: bob, eve
`);

let srv = null;
async function start() {
  srv = spawn(BIN, ["-c", join(dir, "t.conf")], { stdio: ["ignore", "ignore", "pipe"] });
  let log = "";
  srv.stderr.on("data", (d) => (log += d));
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${BASE}/.cpr/health`)).ok) return; } catch {}
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("server did not start: " + log.slice(-500));
}
async function stop() {
  if (!srv) return;
  const done = new Promise((r) => srv.once("exit", r));
  srv.kill("SIGTERM");
  await done;
  srv = null;
}
const curl = (...args) => execFileSync("curl", ["-s", "-o", "/dev/null", "-w", "%{http_code}", ...args]).toString();

await start();
const b = await chromium.launch({ executablePath: exe, args: ["--no-sandbox"] });
const problems = [];
function watch(pg) {
  pg.on("console", (m) => {
    // the deliberate 401s (anonymous loads, wrong passwords) and 403s (the ban) are expected
    if (m.type() === "error" && !/40[13]/.test(m.text())) problems.push("console: " + m.text().slice(0, 180));
  });
  pg.on("pageerror", (e) => problems.push("pageerror: " + String(e).slice(0, 180)));
  return pg;
}
const listed = async (pg) => {
  await pg.waitForSelector(".card, .list tr", { timeout: 10000 }).catch(() => {});
  return (await pg.locator(".card, .list tr").count()) > 0 && (await pg.locator("body").innerText()).includes("docs");
};
const signInShown = async (pg) => {
  await pg.waitForSelector("form.signin", { timeout: 10000 }).catch(() => {});
  return (await pg.locator("form.signin").count()) > 0;
};
async function signIn(pg, user, pw) {
  if (user !== null) await pg.fill("form.signin input[name=username]", user);
  await pg.fill("form.signin input[name=password]", pw);
  await pg.press("form.signin input[name=password]", "Enter"); // Enter submits
}

try {
  console.log("== sign in through the form");
  const A = await b.newContext({ viewport: { width: 375, height: 740 } }); // phone width
  const pg = watch(await A.newPage());
  await pg.goto(`${BASE}/docs/`);
  check("an anonymous visit gets the sign-in view", await signInShown(pg));
  check("username and password fields, password hidden",
    (await pg.locator("input[name=username][autocomplete=username]").count()) === 1 &&
    (await pg.locator("input[name=password][type=password]").count()) === 1);
  await pg.fill("form.signin input[name=password]", "abc");
  await pg.click("form.signin .reveal");
  check("show password reveals it", (await pg.locator("input[name=password][type=text]").count()) === 1);
  await pg.click("form.signin .reveal");

  await signIn(pg, "bob", "nope");
  await pg.waitForSelector("form.signin .pw-error", { timeout: 10000 }).catch(() => {});
  const wrongMsg = await pg.locator("form.signin .pw-error").innerText().catch(() => "");
  check("wrong password: a clear message", /wrong username or password/.test(wrongMsg), wrongMsg);

  await signIn(pg, "bob", "hunter22");
  check("signed in, and still on the page it was on", (await listed(pg)) && new URL(pg.url()).pathname === "/docs/", pg.url());
  check("the page names the account", (await pg.locator(".user-btn").first().innerText().catch(() => "")).trim() === "bob");
  const ck = (await A.cookies()).find((c) => c.name === "cppwd");
  check("cookie: HttpOnly, SameSite=Lax, persistent (expires)", !!ck && ck.httpOnly && ck.sameSite === "Lax" && ck.expires > Date.now() / 1000 + 86400, JSON.stringify(ck));
  const stored = await pg.evaluate(() => JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage }));
  check("nothing sensitive in local/session storage", !/hunter22|fps_/.test(stored), stored.slice(0, 200));

  console.log("== reload, new tab, server restart");
  await pg.reload();
  check("still signed in after a reload", await listed(pg));
  const tab = watch(await A.newPage());
  await tab.goto(`${BASE}/docs/`);
  check("signed in in a new tab", await listed(tab));
  await tab.close();
  await stop();
  await start();
  await pg.reload();
  check("still signed in after the server restarted", await listed(pg));

  console.log("== curl: ?pw= and Basic");
  check("?pw=password lists", curl(`${BASE}/docs/?ls&pw=hunter22`) === "200");
  check("?pw=user:password lists", curl(`${BASE}/docs/?ls&pw=bob:hunter22`) === "200");
  check("a wrong ?pw= is a 401", curl(`${BASE}/docs/?ls&pw=nope`) === "401");
  check("Basic user:password lists", curl("-u", "bob:hunter22", `${BASE}/docs/?ls`) === "200");
  check("Basic with a wrong password is a 401", curl("-u", "bob:wrong", `${BASE}/docs/?ls`) === "401");
  check("no credentials: 401", curl(`${BASE}/docs/?ls`) === "401");

  console.log("== log out on this device; everywhere from a second browser");
  const B = await b.newContext();
  const pg2 = watch(await B.newPage());
  await pg2.goto(`${BASE}/docs/`);
  await signInShown(pg2);
  await signIn(pg2, null, "hunter22"); // password only (upstream-style)
  check("password-only sign-in works (second browser)", await listed(pg2));
  const C = await b.newContext();
  const pg3 = watch(await C.newPage());
  await pg3.goto(`${BASE}/docs/`);
  await signInShown(pg3);
  await signIn(pg3, "bob", "hunter22");
  check("third browser signed in", await listed(pg3));

  await pg3.click(".user-btn");
  await pg3.click("[role=menuitem]:has-text('log out')");
  check("log out: the sign-in view, on the same page", (await signInShown(pg3)) && new URL(pg3.url()).pathname === "/docs/");
  await pg.reload();
  check("logging out one browser leaves the others signed in", await listed(pg));

  if (!(await pg2.locator("button[title^='control panel']:visible").count())) await pg2.click(".user-btn");
  await pg2.locator("button[title^='control panel']:visible").first().click();
  await pg2.locator(".cp-navbtn", { hasText: "Account" }).click();
  await pg2.waitForSelector("button:has-text('everywhere')", { timeout: 10000 });
  await pg2.click("button:has-text('everywhere')");
  await pg2.waitForTimeout(800);
  check("after log out everywhere, that browser is signed out", await signInShown(pg2));
  await pg.reload(); // the app is cached now: the server answers 304, which must not be blank
  check("…and so is the other one", await signInShown(pg));

  console.log("== too many attempts (bans 127.0.0.1: last)");
  for (let i = 0; i < 5; i++) {
    await signIn(pg, "bob", "wrong" + i);
    await pg.waitForTimeout(300);
  }
  await pg.waitForSelector("text=/too many attempts/", { timeout: 10000 }).catch(() => {});
  const banMsg = await pg.locator("form.signin .pw-error").innerText().catch(() => "");
  check("the ban is shown with its wait", /too many attempts — wait \d/.test(banMsg), banMsg);
  check("the submit button is off while banned", await pg.locator("form.signin button[type=submit]").isDisabled());
  check("curl is refused too while banned (403)", curl("-u", "bob:hunter22", `${BASE}/docs/?ls`) === "403");

  check("no console errors or page exceptions", problems.length === 0, problems.join(" | "));
} catch (e) {
  check("test ran to the end", false, String(e).slice(0, 300));
} finally {
  await b.close();
  await stop();
  rmSync(dir, { recursive: true, force: true });
}
console.log(`${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);

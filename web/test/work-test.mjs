// Working with files: what is left when a part of it fails, copying without https, and the
// keyboard in dialogs. Against a real server.
//
//   npm run build && node test/work-test.mjs <fileparty binary> [port]   (playwright-core, ffmpeg)
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { start, launch } from "./phone-rig.mjs";

const [bin, port = "3983"] = process.argv.slice(2);
if (!bin) { console.error("usage: node test/work-test.mjs <fileparty binary> [port]"); process.exit(2); }
let fails = 0;
const check = (name, ok, got) => {
  if (!ok) fails++;
  console.log(`  ${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : " — " + JSON.stringify(got)}`);
};
const rig = await start(bin, { port: +port, fill: (d) => {
  for (const x of ["names", "from", "to"]) mkdirSync(join(d, x));
  for (const n of ["a1.txt", "a2.txt"]) writeFileSync(join(d, "names", n), n);
  mkdirSync(join(d, "names", "b1.txt")); // in the way of the first
  for (const n of ["free.txt", "taken.txt"]) writeFileSync(join(d, "from", n), n);
  writeFileSync(join(d, "to", "taken.txt"), "here first");
  mkdirSync(join(d, "texts"));
  writeFileSync(join(d, "texts", "old.txt"), Buffer.from("caf\xe9\r\nna\xefve\r\n", "latin1"));
  writeFileSync(join(d, "texts", "mark.txt"), "\uFEFFone\ntwo\r\nthree\n");
  writeFileSync(join(d, "texts", "no-text.txt"), Buffer.from([1, 0, 2, 0xff, 0]));
  writeFileSync(join(d, "texts", "away.txt"), "do not lose this");
} });
const b = await launch(), ctx = await b.newContext(), pg = await ctx.newPage(), errors = [];
pg.setDefaultTimeout(15000);
pg.on("pageerror", (e) => errors.push(String(e)));
const files = async (dir) => { await pg.goto(`${rig.base}/files/${dir}/`); await pg.locator(".card").first().waitFor(); await pg.waitForTimeout(300); };
const card = (name) => pg.locator(`.card:has([title="${name}"])`);
const pick = async (...names) => { for (const n of names) await card(n).locator(".sel").dispatchEvent("click"); };
const until = (f) => pg.waitForFunction(f, null, { timeout: 8000 }).then(() => true, () => false);

// a batch rename of which one is refused: the dialog stays, and goes on from where it is
await files("names");
await pick("a1.txt", "a2.txt");
await pg.locator(".bulkbar .bb-btn", { hasText: "Rename" }).click();
const find = pg.locator('.br-panel input[placeholder^="Find"]'), repl = pg.locator('.br-panel input[placeholder^="Replace"]'), go = pg.locator(".br-panel .btn.primary");
await find.fill("^a");
await repl.fill("b");
await go.click();
await pg.locator(".br-err").waitFor();
await until(() => !document.querySelector(".br-panel .btn.primary").textContent.includes("…"));
check("batch rename: the one refused says so, the other is done", readdirSync(join(rig.data, "names")).sort().join() === "a1.txt,b1.txt,b2.txt", readdirSync(join(rig.data, "names")));
check("only what is left is offered again", /Rename 1$/.test((await go.textContent()).trim()), await go.textContent());
await repl.fill("c");
await go.click();
await pg.locator(".br-panel").waitFor({ state: "detached" }).catch(() => {});
check("with another name both get it, also the one renamed before", readdirSync(join(rig.data, "names")).sort().join() === "b1.txt,c1.txt,c2.txt", readdirSync(join(rig.data, "names")));
await pg.waitForTimeout(600);
await pg.keyboard.press("Control+z");
await until(() => document.querySelector('.card [title="a1.txt"]'));
check("one undo takes the whole batch back", readdirSync(join(rig.data, "names")).sort().join() === "a1.txt,a2.txt,b1.txt", readdirSync(join(rig.data, "names")));

// cut two, one name is taken at the other end: that one is still cut
await files("from");
await pick("free.txt", "taken.txt");
await pg.keyboard.press("Control+x");
// within the app: loading the page anew empties the clipboard
await pg.evaluate(() => { history.pushState(null, "", "/files/to/"); dispatchEvent(new PopStateEvent("popstate")); });
await until(() => document.querySelectorAll(".card").length === 1 && document.querySelector('.card [title="taken.txt"]'));
await pg.keyboard.press("Control+v");
await pg.locator(".toast.error").waitFor();
const clip = await pg.evaluate(() => JSON.parse(localStorage.getItem("cpp-clip") || "null"));
check("a cut file that could not be moved can be pasted elsewhere", existsSync(join(rig.data, "to/free.txt")) && clip?.items.map((x) => x.name).join() === "taken.txt", clip);

// the editor: what it cannot keep, it must not save
await files("texts");
const edit = async (name) => {
  await card(name).click({ button: "right" });
  await pg.locator(".ctx-item", { hasText: /^\s*Edit\b/ }).click();
  await pg.locator(".ed-area").waitFor();
};
const onDisk = (name) => readFileSync(join(rig.data, "texts", name));
const area = pg.locator(".ed-area"), saveIt = async () => { await pg.locator(".editor-top .btn.primary").click(); await pg.locator(".editor").waitFor({ state: "detached" }); };
await edit("old.txt");
check("an old encoding is read, and said", (await area.inputValue()) === "caf\xe9\nna\xefve\n" && /windows-1252/.test(await pg.locator(".ed-hint").textContent()), await area.inputValue());
await area.press("Control+End");
await area.pressSequentially("end");
await saveIt();
check("its letters and line ends survive a save", onDisk("old.txt").equals(Buffer.from("caf\xe9\r\nna\xefve\r\nend")), onDisk("old.txt").toString("latin1"));
await edit("mark.txt");
await area.press("Control+End");
await area.pressSequentially("four");
await saveIt();
check("the mark at the start stays, one odd line end does not change the others", onDisk("mark.txt").equals(Buffer.from("\uFEFFone\ntwo\nthree\nfour")), JSON.stringify(onDisk("mark.txt").toString()));
for (const [name, what] of [["no-text.txt", "what is no text cannot be changed"], ["away.txt", "a file that did not load cannot be replaced by nothing"]]) {
  if (name === "away.txt") await pg.route("**/texts/away.txt*", (r) => r.fulfill({ status: 503, body: "" }));
  await edit(name);
  await pg.locator(".ed-error").waitFor();
  check(what, await area.evaluate((x) => x.readOnly) && await pg.locator(".editor-top .btn.primary").isDisabled());
  await pg.locator(".editor-top .btn", { hasText: "Cancel" }).click();
}

// dialogs and the keyboard
await files("from");
await card("taken.txt").click({ button: "right" });
await pg.locator(".ctx-item", { hasText: "Properties" }).click();
await pg.locator(".dlg.props").waitFor();
await pg.waitForTimeout(100);
const inside = () => pg.evaluate(() => !!document.activeElement.closest("[role=dialog]"));
let stays = await inside();
for (let i = 0; i < 12; i++) { await pg.keyboard.press("Tab"); stays &&= await inside(); }
for (let i = 0; i < 4; i++) { await pg.keyboard.press("Shift+Tab"); stays &&= await inside(); }
check("Tab stays inside an open dialog", stays);
await pg.keyboard.press("Escape");
const unnamed = await pg.evaluate(() => [...document.querySelectorAll("[role=dialog]")].length);
check("Esc closes it", unnamed === 0, unnamed);

// a server on plain http: the browser offers no clipboard there
await ctx.addInitScript(() => {
  Object.defineProperty(navigator, "clipboard", { value: undefined });
  document.addEventListener("copy", () => (window.copied = document.activeElement.value));
});
await files("from");
await card("taken.txt").click({ button: "right" });
await pg.locator(".ctx-item", { hasText: "Copy link" }).click();
await pg.locator(".toast").waitFor();
const got = await pg.evaluate(() => [window.copied, document.querySelector(".toast").textContent.trim()]);
check("a link is copied without https", got[0] === `${rig.base}/files/from/taken.txt` && /link copied/i.test(got[1]), got);

// the search form's filters fold also while one is used
await pg.locator('button[aria-label="search form"]').click();
if (await pg.locator(".sf-panel").count()) {
  await pg.locator(".sf-more").click();
  await pg.locator(".sf-rows input").first().fill("music");
  await pg.locator(".sf-more").click();
  check("search form: the filters fold, and say how many are used", !(await pg.locator(".sf-rows").count()) && (await pg.locator(".sf-more i").textContent()) === "1");
} else check("the search form opens", false);

check("no page errors", !errors.length, errors);
await b.close();
rig.stop();
console.log(fails ? `${fails} failed` : "all passed");
process.exit(fails ? 1 : 0);

// The music player's races (src/lib/player.svelte.js), with <audio> elements this test drives by
// hand: nothing here depends on how fast the server converts or the browser loads.
//
//   npm run build && node test/player-test.mjs <fileparty binary> [port]   (playwright-core, ffmpeg)
import { start, launch } from "./phone-rig.mjs";

const [bin, port = "3982"] = process.argv.slice(2);
if (!bin) { console.error("usage: node test/player-test.mjs <fileparty binary> [port]"); process.exit(2); }
let fails = 0;
const check = (name, ok, got) => {
  if (!ok) fails++;
  console.log(`  ${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : " — " + JSON.stringify(got)}`);
};

const rig = await start(bin, { port: +port });
const b = await launch();
const errors = [];

// Behaves as the HTML spec says where the player depends on it: a new src pauses the element and
// refuses the play() under way with AbortError; an error leaves `paused` as it was.
function fakeAudio() {
  window.made = [];
  class FakeAudio extends EventTarget {
    paused = true; currentTime = 0; duration = NaN; volume = 1; playbackRate = 1; wait = null; url = "";
    constructor() { super(); window.made.push(this); }
    drop() { this.wait?.reject(new DOMException("new load", "AbortError")); this.wait = null; }
    get src() { return this.url; }
    set src(u) { this.url = new URL(u, location.href).href; this.load(); }
    removeAttribute() { this.url = ""; }
    load() { this.drop(); this.paused = true; this.currentTime = 0; this.duration = NaN; }
    play() { this.paused = false; return new Promise((resolve, reject) => (this.wait = { resolve, reject })); }
    pause() { if (this.paused) return; this.paused = true; this.drop(); this.fire("pause"); }
    fire(t) { this.dispatchEvent(new Event(t)); }
    // what the test makes happen
    ready() { this.duration = 10; this.fire("durationchange"); this.fire("canplay"); this.wait?.resolve(); this.wait = null; this.fire("playing"); this.fire("timeupdate"); }
    broken() { this.wait?.reject(new DOMException("", "NotSupportedError")); this.wait = null; this.fire("error"); }
    end() { this.currentTime = 10; this.paused = true; this.fire("pause"); this.fire("ended"); }
  }
  window.Audio = FakeAudio;
  window.live = () => window.made.filter((a) => !a.paused);
  window.fileOf = (a) => decodeURIComponent(a.url.split("/").pop());
}

async function page() {
  const ctx = await b.newContext();
  const pg = await ctx.newPage();
  pg.on("pageerror", (e) => errors.push(String(e)));
  await pg.addInitScript(fakeAudio);
  await pg.goto(`${rig.base}/files/music/`);
  await pg.locator(".card").nth(2).waitFor();
  const click = (n) => pg.locator(".card").nth(n - 1).dispatchEvent("click");
  const state = async () => {
    await pg.waitForTimeout(50); // Svelte's own update
    return pg.evaluate(() => ({
      live: live().map(fileOf),
      spin: !!document.querySelector(".pl-play .spin"),
      title: document.querySelector(".pl-title")?.textContent ?? "",
      err: document.querySelector(".pl-err")?.textContent ?? "",
    }));
  };
  const act = (what) => pg.evaluate((w) => live()[0][w](), what);
  return { pg, ctx, click, state, act };
}

{
  const { click, state, act, ctx, pg } = await page();
  await click(1);
  let s = await state();
  check("a track that is loading shows it", s.spin && s.live.length === 1, s);
  await act("ready");
  s = await state();
  check("it plays: no spinner", !s.spin, s);
  check("the next track is loaded near the end", (await pg.evaluate(() => made.map(fileOf)))[1]?.startsWith("02"), await pg.evaluate(() => made.map(fileOf)));
  await click(3);
  s = await state();
  check("another track chosen while the next is loaded: only the chosen one plays", s.live.length === 1 && s.live[0].startsWith("03"), s);
  await click(2);
  s = await state();
  check("…and again while that one still loads: the last click counts, still shown as loading", s.live.length === 1 && s.live[0].startsWith("02") && s.spin, s);
  await act("ready");
  await act("end");
  s = await state();
  check("a track that ends hands over to the loaded next one", s.live.length === 1 && s.live[0].startsWith("03"), s);
  await ctx.close();
}
{
  const { click, state, pg, ctx } = await page();
  await click(1);
  await pg.locator(".pl-play").click();
  await pg.evaluate(() => made[0].broken());
  const s = await state();
  check("paused while loading: the converted copy does not start by itself", s.live.length === 0 && !s.spin, s);
  await ctx.close();
}
{
  const { click, state, act, ctx } = await page();
  await click(1);
  for (let i = 0; i < 6; i++) await act("broken"); // three tracks, the original and the converted copy
  let s = await state();
  check("no track plays: it says so and stops", !!s.err && !s.spin, s);
  await click(3);
  s = await state();
  check("a click on the track that could not play tries it again", s.live[0]?.startsWith("03") && !s.err, s);
  await ctx.close();
}
{
  const { click, state, act, pg, ctx } = await page();
  await click(1);
  await act("ready");
  await pg.locator(".pl-stop-after").dispatchEvent("click");
  for (let i = 0; i < 2; i++) await act("broken"); // the original and the converted copy
  const s = await state();
  check("stop after this track: also when it breaks off", s.live.every((x) => x.startsWith("01")) && !!s.err, s); // no other one starts
  await ctx.close();
}
check("no page errors", !errors.length, errors);
await b.close();
rig.stop();
console.log(fails ? `${fails} FAILED` : "all passed");
process.exit(fails ? 1 : 0);

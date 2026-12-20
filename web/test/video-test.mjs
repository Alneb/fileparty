// Browser test for the video player (lib/VideoPlayer.svelte): keys with the focus elsewhere,
// seek, speed, mute, sidecar subtitles decoded from Windows-1252, resume, the opening
// double-click. Any page error fails it.
//
// Fixture (a folder `movies/` in the served volume `/files`):
//   ffmpeg -f lavfi -i testsrc=size=640x360:rate=25 -f lavfi -i sine=frequency=440 -t 60 \
//     -c:v libvpx-vp9 -b:v 300k -deadline realtime -c:a libopus "Test Movie.webm"
//   printf '1\r\n00:00:01,000 --> 00:00:30,000\r\n{\\an8}Hola, se\xf1or <i>cami\xf3n</i>\r\n\r\n' > "Test Movie.es.srt"
//   and "Embedded.mkv": the same video with two text streams inside (spa SRT titled "Forzados",
//   forced; eng ASS "Hello <i>world</i>" from 1 s to 20 s):
//   ffmpeg -i "Test Movie.webm" -i f.srt -i e.srt -map 0 -map 1 -map 2 -c:v copy -c:a copy \
//     -c:s:0 srt -c:s:1 ass -metadata:s:s:0 language=spa -metadata:s:s:0 title=Forzados \
//     -disposition:s:0 forced -metadata:s:s:1 language=eng Embedded.mkv
// Run: fileparty -p 3923 -v <data>:files:rwmd; in web/: npx vite --port 5173; then
//   node test/video-test.mjs [http://localhost:5173] [screenshot dir]

import { chromium } from "playwright-core";
import { chromiumPath } from "./chromium.mjs";
const BASE = process.argv[2] || "http://localhost:5173";
const OUT = process.argv[3] || "/tmp";
const b = await chromium.launch({ executablePath: chromiumPath(), args: ["--autoplay-policy=no-user-gesture-required"] });
const pg = await b.newPage({ viewport: { width: 1400, height: 900 } });
const errs = [];
pg.on("pageerror", (e) => errs.push("pageerror: " + e.message));
pg.on("console", (m) => m.type() === "error" && errs.push("console: " + m.text()));
let fails = 0;
const ok = (c, what) => { console.log((c ? "PASS " : "FAIL ") + what); if (!c) fails++; };
const vt = () => pg.evaluate(() => document.querySelector(".vp-video").currentTime);
const paused = () => pg.evaluate(() => document.querySelector(".vp-video").paused);

await pg.goto(BASE + "/.cpr/ui/#/files/movies/");
await pg.locator(".card", { hasText: "Test Movie.webm" }).dblclick();
await pg.waitForSelector(".vp-video");
await pg.waitForFunction(() => document.querySelector(".vp-video").readyState >= 2, null, { timeout: 15000 });
ok(!(await pg.locator("video[controls]").count()), "no native controls");
ok(await pg.locator(".vp-bar button[title^='subtitles']").count() === 1, "subtitles button (sidecar .es.srt found)");
// nothing saved yet: a sidecar starts ON (owner, 2026-12-10)
await pg.waitForTimeout(300);
ok(await pg.locator(".vp-bar button[title^='subtitles'].on").count() === 1, "sidecar subtitles on by default (no saved choice)");
await pg.evaluate(() => { const v = document.querySelector(".vp-video"); v.currentTime = 2; });
await pg.waitForSelector(".vp-cue", { timeout: 5000 }).catch(() => {});
const cue = await pg.locator(".vp-cue").textContent().catch(() => "");
ok(cue.includes("Hola, señor camión"), `cue decoded from Windows-1252, tags stripped: ${JSON.stringify(cue)}`);
// focus elsewhere (the lightbox title), then keys still drive the video, not the file list
await pg.locator(".lb-title").click();
const p0 = await paused();
await pg.keyboard.press(" ");
await pg.waitForTimeout(200);
ok((await paused()) !== p0, "Space toggles play after focus left the video");
ok(await pg.locator(".vp-video").count() === 1 && (await pg.locator(".lb-title").textContent()).includes("Test Movie"), "Space did not change file");
const t0 = await vt();
await pg.keyboard.press("ArrowRight");
await pg.waitForTimeout(200);
ok(Math.abs((await vt()) - t0 - 5) < 1.5, `→ seeks +5 s (${t0.toFixed(1)} → ${(await vt()).toFixed(1)})`);
await pg.keyboard.press(">");
ok(await pg.evaluate(() => document.querySelector(".vp-video").playbackRate) === 1.25, "> speeds up to 1.25×");
await pg.keyboard.press("m");
ok(await pg.evaluate(() => document.querySelector(".vp-video").muted), "M mutes");
await pg.keyboard.press("m");
// seek bar click at 50 %
const bb = await pg.locator(".vp-seek").boundingBox();
await pg.mouse.move(bb.x + bb.width / 2, bb.y + bb.height / 2);
await pg.mouse.down(); await pg.mouse.up();
ok(Math.abs((await vt()) - 30) < 2, `seek bar click at the middle → ${(await vt()).toFixed(1)} s`);
await pg.mouse.move(bb.x + bb.width / 2, bb.y - 200);
await pg.screenshot({ path: OUT + "/player.png" });
// resume: leave at ~30 s, close, reopen
await pg.keyboard.press("k");   // pause → saves
await pg.waitForTimeout(150);
await pg.keyboard.press("Escape");
await pg.waitForSelector(".vp-video", { state: "detached" });
const saved = await pg.evaluate(() => localStorage.getItem("fp.resume"));
ok(/Test Movie\.webm/.test(saved || ""), "position saved: " + saved);
await pg.locator(".card", { hasText: "Test Movie.webm" }).dblclick();
await pg.waitForFunction(() => document.querySelector(".vp-video")?.readyState >= 1, null, { timeout: 15000 });
await pg.waitForTimeout(400);
ok((await vt()) > 25, `resumed at ${(await vt()).toFixed(1)} s`);
ok(await pg.locator(".vp-resume").count() === 1, "resume pill shown");
await pg.screenshot({ path: OUT + "/resumed.png" });
await pg.locator(".vp-resume button").click();
ok((await vt()) < 2, "start over → 0");
// a saved "off" beats the sidecar default: turn off with "c", reopen, still off; then "c" on again
const subsOn = () => pg.locator(".vp-bar button[title^='subtitles'].on").count();
await pg.waitForTimeout(300);
ok(await subsOn() === 1, "subtitles on after reopening (still nothing saved: the default)");
await pg.keyboard.press("c");   // the only sidecar → off, and saved
ok(await subsOn() === 0, "c turns the sidecar off");
await pg.keyboard.press("Escape");
await pg.waitForSelector(".vp-video", { state: "detached" });
await pg.locator(".card", { hasText: "Test Movie.webm" }).dblclick();
await pg.waitForFunction(() => document.querySelector(".vp-video")?.readyState >= 1, null, { timeout: 15000 });
await pg.waitForTimeout(300);
ok(await subsOn() === 0, "a saved off stays off on reopening (the default does not override it)");
await pg.keyboard.press("c");
ok(await subsOn() === 1, "c turns it on again");
// an older saved value is a bare label ("es": the label before 749bacf): still on, not lost
// to the renamed label "Spanish · SRT file" (live regression, 2026-12-10)
await pg.keyboard.press("Escape");
await pg.waitForSelector(".vp-video", { state: "detached" });
await pg.evaluate(() => localStorage.setItem("fp.subs", "es"));
await pg.locator(".card", { hasText: "Test Movie.webm" }).dblclick();
await pg.waitForFunction(() => document.querySelector(".vp-video")?.readyState >= 1, null, { timeout: 15000 });
await pg.waitForTimeout(300);
ok(await subsOn() === 1, "an old label-only preference still turns the sidecar on");
// Shift+→ is still "next file" for the lightbox (only one file here: stays)
ok(!(await pg.evaluate(() => !!document.fullscreenElement)), "the opening double-click did not go full screen");
// embedded streams (server-side ?th=subs / ?th=vtt&sub=N)
// The bar hides while the pointer rests (.vp.idle): move over the player first, as a person would.
const subsButton = async () => {
  await pg.locator(".vp").hover({ position: { x: 40, y: 40 } });
  await pg.locator(".vp-bar button[title^='subtitles']").click();
};
await pg.keyboard.press("Escape");
await pg.waitForSelector(".vp-video", { state: "detached" });
await pg.evaluate(() => localStorage.removeItem("fp.subs"));
await pg.locator(".card", { hasText: "Embedded.mkv" }).dblclick();
await pg.waitForFunction(() => document.querySelector(".vp-video")?.readyState >= 2, null, { timeout: 15000 });
await pg.locator(".vp-bar button[title^='subtitles']").waitFor({ timeout: 5000 });
await pg.waitForTimeout(500);   // the server's stream list has arrived by now (a late apply())
ok(await subsOn() === 0, "embedded streams stay off with nothing saved (only sidecars default on)");
await subsButton();
const items = await pg.locator(".vp-menu button").allTextContents();
ok(items.map((x) => x.trim()).join("|") === "off|Spanish · Forzados · SRT · track 1|English · ASS · track 2",
  "embedded streams listed, named by language, title, format and track: " + JSON.stringify(items));
await pg.locator(".vp-menu button", { hasText: "English" }).click();
await pg.evaluate(() => { const v = document.querySelector(".vp-video"); v.currentTime = 3; });
await pg.waitForSelector(".vp-cue", { timeout: 10000 }).catch(() => {});
const ecue = await pg.locator(".vp-cue").textContent().catch(() => "");
ok(ecue.trim() === "Hello world", "embedded ASS stream shown: " + JSON.stringify(ecue));
// a long extraction: the server answers 202 + Retry-After; the player asks again
let asked = 0;
await pg.route(/th=vtt&sub=0/, (route) => (++asked === 1
  ? route.fulfill({ status: 202, headers: { "retry-after": "2" }, body: "making the subtitles: ask again\n" })
  : route.continue()));
await subsButton();
await pg.locator(".vp-menu button", { hasText: "Forzados" }).click();
await subsButton();
ok(/loading/.test(await pg.locator(".vp-menu button", { hasText: "Forzados" }).textContent()), "menu says loading while the server works");
await pg.keyboard.press("Escape");
await pg.waitForFunction(() => document.querySelector(".vp-cue")?.textContent.includes("Solo forzados"), null, { timeout: 15000 }).catch(() => {});
ok(asked >= 2 && (await pg.locator(".vp-cue").textContent().catch(() => "")).includes("Solo forzados"), `202 then retried (${asked} requests), stream shown`);
ok(errs.length === 0, "no console errors: " + JSON.stringify(errs));
await b.close();
console.log(fails ? `RESULT: FAIL (${fails})` : "RESULT: PASS");
process.exit(fails ? 1 : 0);

// What the phone tests and screenshots share: a throwaway fileparty with small files in it, behind
// a proxy that serves web/dist (so a UI change is tested without building the server), and a
// browser page that behaves like a phone.
import { chromium } from "playwright-core";
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import { dirname, extname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const TYPES = { ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2", ".wasm": "application/wasm" };

export const VIDEOS = {
  "Portrait 9x16.webm": [360, 640],
  "Wide 16x9.webm": [640, 360],
  "Ultrawide 21x9.webm": [840, 360],
  "Old 4x3.webm": [480, 360],
};
export const LONG = "VID_20241122_183015_a very long camera name that never ends (1).webm";

const ff = (...a) => execFileSync("ffmpeg", ["-v", "error", "-y", ...a]);

/** The files the tests look at: a few hundred KB. */
function fixture(data) {
  for (const d of ["movies", "photos", "music", "docs", "A folder with quite a long name that has to fit somewhere"])
    mkdirSync(join(data, d), { recursive: true });
  for (const [name, [w, h]] of Object.entries(VIDEOS))
    ff("-f", "lavfi", "-i", `testsrc2=size=${w}x${h}:rate=10`, "-f", "lavfi", "-i", "sine=frequency=440", "-t", "20",
      "-c:v", "libvpx-vp9", "-b:v", "100k", "-deadline", "realtime", "-cpu-used", "8", "-pix_fmt", "yuv420p", "-c:a", "libopus", join(data, "movies", name));
  writeFileSync(join(data, "movies", LONG), readFileSync(join(data, "movies/Wide 16x9.webm")));
  writeFileSync(join(data, "movies/Wide 16x9.en.srt"), "1\n00:00:00,200 --> 00:00:19,000\nA subtitle line that is long enough to wrap on the screen of a phone\n");
  for (let i = 1; i <= 8; i++)
    ff("-f", "lavfi", "-i", `gradients=s=${i % 3 ? "1200x800" : "800x1200"}:seed=${i}:n=3`, "-frames:v", "1", join(data, `photos/IMG_2024110${i}.jpg`));
  for (let i = 1; i <= 3; i++)
    ff("-f", "lavfi", "-i", `sine=frequency=${i * 200}`, "-t", "30", "-metadata", `title=Song number ${i}`, "-metadata", "artist=Some Artist", join(data, `music/0${i} - Song number ${i}.mp3`));
  writeFileSync(join(data, "Holiday picture with a long name, taken in the mountains.jpg"), readFileSync(join(data, "photos/IMG_20241101.jpg")));
  writeFileSync(join(data, "README.md"), "# Read me\nSome text about this folder.\n");
  writeFileSync(join(data, "docs/log.txt"), Array.from({ length: 300 }, (_, i) => `${i} a line in a log file that is quite long, to see how it wraps`).join("\n"));
}

/** The server on `port`, with the UI in `dist` in place of the one built into it. */
export async function serveUi(port, { dist = join(here, "../dist"), listen = 0 } = {}) {
  if (!existsSync(join(dist, "index.html"))) throw new Error(`no built UI in ${dist}: npm run build`);
  const html = readFileSync(join(dist, "index.html"), "utf8").replaceAll("%FP_UI%", "/.cpr/ui");
  const proxy = http.createServer((req, res) => {
    const path = decodeURIComponent(req.url.split("?")[0]);
    if (path.startsWith("/.cpr/ui/assets/")) {
      const f = join(dist, path.slice("/.cpr/ui/".length));
      if (!existsSync(f)) { res.statusCode = 404; return res.end(); }
      res.setHeader("content-type", TYPES[extname(f)] || "application/octet-stream");
      return res.end(readFileSync(f));
    }
    // a download is a "document" too, for the browser
    if (req.headers["sec-fetch-dest"] === "document" && !/[?&](zip|tar|dl)\b/.test(req.url)) {
      res.setHeader("content-type", "text/html; charset=utf-8");
      return res.end(html);
    }
    const up = http.request({ port, host: "127.0.0.1", path: req.url, method: req.method, headers: req.headers }, (r) => {
      res.writeHead(r.statusCode, r.headers);
      r.pipe(res);
    });
    up.on("error", () => { res.statusCode = 502; res.end(); });
    res.on("close", () => up.destroy());
    req.pipe(up);
  });
  await new Promise((ok) => proxy.listen(listen, "127.0.0.1", ok));
  return { base: `http://127.0.0.1:${proxy.address().port}`, stop: () => { proxy.closeAllConnections(); proxy.close(); } };
}

/** Start a server behind the proxy, with the fixture (or what `fill(data)` writes). */
export async function start(bin, { dist, port = 3981, fill = fixture } = {}) {
  const work = mkdtempSync(join(tmpdir(), "fp-phone-"));
  const data = join(work, "data");
  mkdirSync(data);
  fill(data);
  const srv = spawn(bin, ["-p", String(port), "--e2ds", "--e2ts", "--hist", join(work, "hist"), "-a", "tok:tokpassword",
    "-v", `${data}:files:rwmd:A,tok`, ...(fill === fixture ? ["-v", `${join(data, "docs")}:private:A,tok`] : [])], { stdio: "ignore" });
  const ui = await serveUi(port, { dist });
  const { base } = ui;
  const stop = () => { srv.kill("SIGKILL"); ui.stop(); rmSync(work, { recursive: true, force: true, maxRetries: 5 }); };
  process.once("exit", stop); // also after an error: a server left behind answers the next run with its old files
  for (let i = 0; ; i++) {
    if (await fetch(`${base}/files/?ls`).then((r) => r.ok, () => false)) break;
    if (i > 400 || srv.exitCode !== null) { stop(); throw new Error("the server did not start"); }
    await new Promise((r) => setTimeout(r, 100));
  }
  return { base, data, stop };
}

export const launch = () => chromium.launch({
  // the full browser: Playwright's headless shell has no H.264, and no full screen
  executablePath: ["/usr/bin/chromium-browser", "/usr/bin/chromium"].find(existsSync),
  args: ["--autoplay-policy=no-user-gesture-required", "--no-sandbox"],
});

/** A phone: touch, its size, and the parts of the screen the system covers (notch, home bar).
 *  insets: what a phone on its side keeps free at both sides, true for 47 (0 and false: none, as
 *  in most Android browsers); turn: 90 with its top at the left, 270 at the right (a picture
 *  taken with page.screenshot() turns it back to 90). */
export async function phonePage(browser, { w, h, theme = "dark", insets = true, turn = 90, storage = {} }) {
  const ctx = await browser.newContext({ viewport: { width: w, height: h }, isMobile: true, hasTouch: true, deviceScaleFactor: 2, colorScheme: theme });
  await ctx.addInitScript((s) => { if (location.protocol === "about:") return; for (const [k, v] of Object.entries(s)) localStorage.getItem(k) ?? localStorage.setItem(k, v); }, storage);
  const pg = await ctx.newPage();
  const safe = !insets ? { top: 0, bottom: 0, left: 0, right: 0 } : w > h ? { top: 0, bottom: 21, left: insets === true ? 47 : insets, right: insets === true ? 47 : insets } : { top: 0, bottom: 34, left: 0, right: 0 };
  const cdp = await ctx.newCDPSession(pg);
  await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: safe });
  // the page only: Playwright sets the rest of the screen itself, again at every new size
  if (w > h && turn !== 90) await cdp.send("Emulation.setDeviceMetricsOverride", { width: w, height: h, deviceScaleFactor: 2, mobile: true, screenOrientation: { type: "landscapeSecondary", angle: turn } });
  // safe: what the browser says; clear: what must stay free of text and buttons (not the side
  // without the notch)
  const clear = w > h ? { ...safe, [turn === 90 ? "right" : "left"]: 0 } : safe;
  return { ctx, pg, safe, clear, cdp };
}

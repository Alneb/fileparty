// Browser test (playwright-core, through phone-rig.mjs): CI has no browser and leaves it out.
// The UI on a phone: the whole frame of a video of any shape is on the screen (viewer, full
// screen, upright and on its side), its controls can be pressed, and no main screen runs off the
// sides or leaves a button under the tabs.
//
// Run (after `npm run build`): node test/phone-test.mjs <fileparty binary> [port]
// The UI tested is web/dist, whatever the binary has built in (phone-rig.mjs). Needs ffmpeg and
// Chromium. ONLY=video|screens|sideways|tiles runs one part.
import { copyFileSync } from "node:fs";
import { join } from "node:path";
import { LONG, VIDEOS, launch, phonePage, start } from "./phone-rig.mjs";

if (!process.argv[2]) { console.error("usage: node test/phone-test.mjs <fileparty binary> [port]"); process.exit(2); }
const rig = await start(process.argv[2], { port: Number(process.argv[3] || 3981), dist: process.env.DIST || undefined });
const b = await launch();
let fails = 0, passes = 0;
const ok = (c, what, detail = "") => {
  if (c) passes++; else fails++;
  console.log(`  ${c ? "ok  " : "FAIL"} ${what}${c ? "" : " — " + detail}`);
};
const SIZES = [[360, 640], [390, 844], [430, 932], [844, 390]];
const only = process.env.ONLY;
const problems = [];
const watch = (pg, name) => pg.on("pageerror", (e) => problems.push(`${name}: ${e.message}`));

/// Where the picture itself is (the <video> box holds it letterboxed), cut by nothing on the way
/// up, against the part of the screen the system leaves free.
const frame = (pg, safe) => pg.evaluate((safe) => {
  const v = document.querySelector(".vp-video");
  const r = v.getBoundingClientRect(), ar = v.videoWidth / v.videoHeight;
  const w = Math.min(r.width, r.height * ar), h = w / ar;
  const pic = { l: r.left + (r.width - w) / 2, t: r.top + (r.height - h) / 2 };
  Object.assign(pic, { r: pic.l + w, b: pic.t + h, w, h });
  let clip = { l: safe.left, t: safe.top, r: innerWidth - safe.right, b: innerHeight - safe.bottom };
  for (let n = v.parentElement; n; n = n.parentElement) {
    if (getComputedStyle(n).overflow === "visible") continue;
    const c = n.getBoundingClientRect();
    if (n !== document.documentElement && n !== document.body)
      clip = { l: Math.max(clip.l, c.left), t: Math.max(clip.t, c.top), r: Math.min(clip.r, c.right), b: Math.min(clip.b, c.bottom) };
  }
  const best = Math.min((innerWidth - safe.left - safe.right), (innerHeight - safe.top - safe.bottom) * ar);
  return {
    fit: getComputedStyle(v).objectFit,
    whole: pic.l >= clip.l - 1 && pic.t >= clip.t - 1 && pic.r <= clip.r + 1 && pic.b <= clip.b + 1,
    size: w / best, pic, clip,
  };
}, safe);

/// The controls no finger can press: off the screen, covered, or under the system's bars.
const unreachable = (pg, sel, safe, min = 0) => pg.evaluate(([sel, safe, min]) => [...document.querySelectorAll(sel)].filter((x) => x.offsetWidth).map((x) => {
  const r = x.getBoundingClientRect(), cx = (r.left + r.right) / 2, cy = (r.top + r.bottom) / 2;
  const name = (x.title || x.textContent).trim().slice(0, 24);
  if (r.left < safe.left - 1 || r.right > innerWidth - safe.right + 1 || r.top < 0 || r.bottom > innerHeight - safe.bottom + 1) return `${name}: off`;
  if (!x.contains(document.elementFromPoint(cx, cy))) return `${name}: covered`;
  if (r.width < min || r.height < min) return `${name}: ${Math.round(r.width)}×${Math.round(r.height)}`;
}).filter(Boolean), [sel, safe, min]);

const card = (pg, name) => pg.locator(".card").filter({ has: pg.locator(`.name[title="${name}"]`) }).first();
const list = async (pg, path) => { await pg.goto(rig.base + path); await pg.locator(".card, .list tbody tr").first().waitFor(); };
const showControls = async (pg, w, h) => {
  if (await pg.locator(".vp.idle").count()) await pg.touchscreen.tap(w / 2, h / 2);
  await pg.waitForTimeout(350);
};

if (!only || only === "video") for (const [w, h] of SIZES) {
  console.log(`video, ${w}×${h}`);
  const { ctx, pg, safe, clear } = await phonePage(b, { w, h });
  watch(pg, `${w}×${h}`);
  for (const name of [...Object.keys(VIDEOS), LONG]) {
    await list(pg, "/files/movies/");
    await card(pg, name).tap();
    await pg.waitForFunction(() => document.querySelector(".vp-video")?.readyState >= 2, null, { timeout: 15000 });
    await pg.waitForTimeout(200);
    const short = name.slice(0, 14);
    const f = await frame(pg, safe);
    ok(f.whole && f.fit === "contain", `${short}: the whole frame shows`, JSON.stringify(f));
    ok(f.size > (h > w ? 0.85 : 0.98), `${short}: as large as the screen allows`, f.size.toFixed(2));
    await showControls(pg, w, h);
    const bad = await unreachable(pg, ".vp-bar .vp-b, .lb-top button, .lb-top a", clear, 38);
    ok(!bad.length, `${short}: every control can be pressed`, bad.join(", "));
    if (name === "Wide 16x9.webm") {
      await pg.locator(".vp-cue").waitFor();
      const cue = await pg.evaluate(() => {
        const c = document.querySelector(".vp-cue").getBoundingClientRect(), bar = document.querySelector(".vp-line").getBoundingClientRect();
        return c.left >= 0 && c.right <= innerWidth && c.bottom <= bar.top + 12;
      });
      ok(cue, "subtitles are on the screen, clear of the controls");
      await pg.locator(".vp-rate").tap();
      const menu = await pg.evaluate(() => { const m = document.querySelector(".vp-menu").getBoundingClientRect(); return m.top >= 0 && m.bottom <= innerHeight && m.right <= innerWidth; });
      ok(menu, "the speed menu is on the screen");
      await pg.locator(".vp-rate").tap();
    }
    await showControls(pg, w, h);
    await pg.locator(".vp-bar button[title^='full screen']").tap();
    await pg.waitForFunction(() => document.fullscreenElement, null, { timeout: 5000 }).catch(() => {});
    await pg.waitForTimeout(300);
    const fs = await frame(pg, safe);
    ok(await pg.evaluate(() => !!document.fullscreenElement) && fs.whole && fs.size > 0.98, `${short}: whole in full screen`, JSON.stringify(fs));
    await pg.evaluate(() => document.exitFullscreen());
    await pg.waitForTimeout(200);
  }
  // left alone, the bars go away
  if (w > h) {
    await list(pg, "/files/movies/");
    await card(pg, "Ultrawide 21x9.webm").tap();
    await pg.waitForSelector(".vp.idle", { timeout: 15000 });
    await pg.waitForTimeout(400);
    ok(await pg.evaluate(() => getComputedStyle(document.querySelector(".lb-top")).opacity === "0"), "on its side, the top bar leaves with the controls");
  }
  await ctx.close();
}

if (!only || only === "screens") for (const [w, h] of [[360, 640], [390, 844], [844, 390]]) {
  console.log(`screens, ${w}×${h}`);
  const { ctx, pg, clear: safe } = await phonePage(b, { w, h });
  watch(pg, `${w}×${h}`);
  const noSideways = async (what) => {
    const o = await pg.evaluate(() => {
      const c = document.querySelector(".content");
      const wide = (x) => x && x.scrollWidth > x.clientWidth + 1;
      return [wide(document.documentElement) && "page", wide(c) && "files", wide(document.querySelector(".lightbox")) && "viewer", wide(document.querySelector(".dlg-wrap:not(.dl-wrap)")) && "dialog"].filter(Boolean);
    });
    ok(!o.length, `${what}: nothing runs off the side`, o.join(", "));
  };
  const menuFits = async (what) => {
    const r = await pg.evaluate(() => {
      const m = document.querySelector(".ctx"), last = [...m.querySelectorAll(".ctx-item")].at(-1);
      last.scrollIntoView();
      const l = last.getBoundingClientRect();
      return { on: last.contains(document.elementFromPoint((l.left + l.right) / 2, (l.top + l.bottom) / 2)), b: l.bottom, name: last.textContent.trim() };
    });
    ok(r.on && r.b <= h - safe.bottom, `${what}: its last line can be pressed`, JSON.stringify(r));
  };
  await list(pg, "/files/");
  await noSideways("grid");
  ok(await pg.locator(".tabs").count() === 1, "the phone's layout is on");
  // a tab's empty edge may reach under the home bar, its icon and word may not
  const tabs = [
    ...(await unreachable(pg, ".tabs .tab, .toolbar .icon-btn", { ...safe, bottom: 0, left: 0 }, 38)),
    ...(await unreachable(pg, ".tabs .tab svg", safe)),
  ];
  ok(!tabs.length, "tabs and header buttons can be pressed", tabs.join(", "));
  await pg.locator(".toolbar button[title='more actions' i]").tap();
  await menuFits("folder menu");
  await pg.keyboard.press("Escape");
  await list(pg, "/files/photos/");
  await noSideways("photos");
  await list(pg, "/files/movies/");
  await noSideways("videos");
  await pg.waitForFunction(() => document.querySelectorAll(".card img.film").length >= 5, null, { timeout: 30000 }).catch(() => {});
  const th = await pg.evaluate(() => [...document.querySelectorAll(".card img.film")].map((i) => [getComputedStyle(i).objectFit, +(i.naturalWidth / i.naturalHeight).toFixed(2)]));
  ok(th.length >= 5 && th.every(([f]) => f === "contain") && th.some(([, a]) => a < 0.7) && th.some(([, a]) => a > 2), "thumbnails show a video's whole frame", JSON.stringify(th));
  ok(await card(pg, LONG).locator(".name").isVisible(), "a folder of videos shows their names");
  // the same folder as a list: a long name pushed the size and the ⋯ off the screen
  await pg.locator(".toolbar button[title='more actions' i]").tap();
  await pg.locator(".ctx-item[title='list view']").tap();
  await pg.locator(".list tbody tr").first().waitFor();
  await noSideways("list with a long name");
  const rows = await pg.evaluate((r) => [...document.querySelectorAll(".list .menu-btn")].filter((x) => x.getBoundingClientRect().right > innerWidth - r).length, safe.right);
  ok(rows === 0, "list: every row's ⋯ is on the screen", String(rows));
  await pg.evaluate(() => document.querySelector(".list .c-sel input").click());
  await pg.locator(".bulkbar").waitFor();
  const bulk = await unreachable(pg, ".bulkbar button", safe, 38);
  ok(!bulk.length, "selection bar: every action can be pressed", bulk.join(", "));
  await pg.locator(".toolbar button[title='more actions' i]").tap();
  await pg.locator(".ctx-item[title='grid view']").tap();

  await list(pg, "/files/photos/");
  await card(pg, "IMG_20241103.jpg").dispatchEvent("click");   // no names among photos
  await pg.locator("img.lb-media").waitFor();
  await pg.waitForTimeout(400);
  const pic = await pg.evaluate(() => { const r = document.querySelector("img.lb-media").getBoundingClientRect(), t = document.querySelector(".lb-top").getBoundingClientRect(); return [r.left, r.top - t.bottom, innerWidth - r.right, innerHeight - r.bottom]; });
  ok(pic.every((x) => x >= -1), "picture: whole, under the bar", JSON.stringify(pic));
  await pg.locator(".lb-top button[title=more]").tap();
  await menuFits("viewer menu");
  await pg.keyboard.press("Escape");
  ok(await pg.locator(".lightbox").count() === 1 && !(await pg.locator(".ctx").count()), "Esc closes the menu, not the viewer");

  // a dialog taller than the screen starts at its head (it was above the top, out of reach)
  await list(pg, "/files/docs/");
  await pg.evaluate(async () => { const f = new FormData(); for (const [k, v] of [["act", "login"], ["cppwd", "tokpassword"], ["uname", "tok"]]) f.append(k, v); await fetch("/", { method: "POST", body: f }); });
  await list(pg, "/files/");
  await card(pg, "docs").locator(".corner").tap();
  await pg.locator(".ctx-item", { hasText: /^\s*Share/ }).tap();
  await pg.locator(".dlg.sh").waitFor();
  await pg.waitForTimeout(300);
  ok(await pg.evaluate(() => { document.querySelector(".dlg-wrap").scrollTop = 0; return document.querySelector(".dlg.sh .dlg-x").getBoundingClientRect().top >= 0; }), "share dialog: its head and × can be reached");
  await noSideways("share dialog");
  await pg.locator(".dlg.sh .dlg-x").tap();
  for (const [what, item] of [["settings", "Settings"], ["control panel", "Control panel"]]) {
    await pg.locator(".tabs button[title=account]").tap();
    await pg.locator(".ctx-item", { hasText: item }).tap();
    await pg.waitForTimeout(500);
    await noSideways(what);
    const x = await unreachable(pg, ".settings .close, .cp-tool", safe, 30);
    ok(!x.length, `${what}: × can be pressed`, x.join(", "));
    await pg.keyboard.press("Escape");
    await pg.waitForTimeout(200);
  }
  // the upload list and its message stay above the tabs
  await list(pg, "/files/docs/");
  await pg.locator("input[type=file]").first().setInputFiles([{ name: "from the phone.txt", mimeType: "text/plain", buffer: Buffer.from("x" + w + Math.random()) }]);
  await pg.locator(".toast").waitFor();
  const up = await pg.evaluate(() => {
    const r = (s) => document.querySelector(s)?.getBoundingClientRect();
    const q = r(".upq"), t = r(".toast"), tabs = r(".tabs");
    const hit = (a, z) => a && z && a.left < z.right && z.left < a.right && a.top < z.bottom && z.top < a.bottom;
    return { q: !!q, tabs: hit(q, tabs), toast: hit(q, t) };
  });
  ok(up.q && !up.tabs && !up.toast, "upload list: not over the tabs, not under the message", JSON.stringify(up));
  // music
  await list(pg, "/files/music/");
  await card(pg, "01 - Song number 1.mp3").tap();
  await pg.locator(".player").waitFor();
  await pg.waitForTimeout(500);
  await noSideways("music");
  const pl = await unreachable(pg, ".player .pl-btn", safe, 38);
  ok(!pl.length, "music player: every button can be pressed", pl.join(", "));
  await ctx.close();
}

// A phone on its side: the notch's side is used by the tabs, the other one by the files, in both
// rotations; without a notch there is no band at all.
const turnTo = (cdp, w, h, angle) => cdp.send("Emulation.setDeviceMetricsOverride", { width: w, height: h, deviceScaleFactor: 2, mobile: true, screenOrientation: { type: angle === 90 ? "landscapePrimary" : "landscapeSecondary", angle } });
if (!only || only === "sideways") for (const [w, h, insets, turn] of [[844, 390, 0, 90], [852, 393, 59, 90], [852, 393, 59, 270], [844, 340, 47, 90], [667, 375, 0, 90]]) {
  const at = `sideways, ${w}×${h}, ${insets ? `notch ${insets} at the ${turn === 90 ? "left" : "right"}` : "no notch"}`;
  console.log(at);
  const { ctx, pg, clear: safe, cdp } = await phonePage(b, { w, h, insets, turn });
  watch(pg, at);
  // whatever can be pressed or read there, in what lies on top
  const clear = async (what) => {
    const bad = await pg.evaluate(([l, r]) => {
      const out = [];
      for (const x of document.querySelectorAll("button, a, input, select, textarea, .card, .crumb, .count, h1, h2, h3, video")) {
        const o = x.getBoundingClientRect(), s = getComputedStyle(x);
        if (o.width < 2 || s.visibility === "hidden" || s.opacity === "0" || o.bottom < 0 || o.top > innerHeight) continue;
        const hit = document.elementFromPoint(Math.min(innerWidth - 2, Math.max(1, (o.left + o.right) / 2)), Math.min(innerHeight - 2, Math.max(1, (o.top + o.bottom) / 2)));
        if (!hit || !(x.contains(hit) || hit.contains(x))) continue;
        // a tab's own edge reaches 10 px in, where no notch does; its icon does not
        const slack = x.classList.contains("tab") ? 10 : 0;
        if ((l && o.left < l - slack - 1) || (r && o.right > innerWidth - r + slack + 1)) out.push(`${x.tagName.toLowerCase()}.${x.className} ${(x.title || x.textContent).trim().slice(0, 20)} ${Math.round(o.left)}-${Math.round(o.right)}`);
      }
      return out;
    }, [safe.left, safe.right]);
    ok(!bad.length, `${what}: nothing under the notch`, bad.slice(0, 5).join(" | "));
  };
  await list(pg, "/files/");
  await pg.waitForTimeout(400);
  const g = await pg.evaluate(() => {
    const c = [...document.querySelectorAll(".grid .card")].map((x) => x.getBoundingClientRect()), top = c[0].top;
    const row = c.filter((x) => x.top === top), t = document.querySelector(".tabs").getBoundingClientRect(), i = document.querySelector(".tabs svg").getBoundingClientRect();
    const second = c.find((x) => x.top > top);
    return { cols: row.length, l: row[0].left, r: row.at(-1).right, second: second?.bottom, tabs: [t.left, t.right], icon: [i.left, i.right] };
  });
  const used = (g.r - g.l) / w, want = w < 800 ? 0.87 : insets ? 0.86 : 0.89;
  ok(used >= want, `the files use ${Math.round(used * 100)} % of the width`, JSON.stringify(g));
  ok(g.cols >= (w > 800 ? 5 : 4), `${g.cols} tiles in a row`);
  ok(g.second <= h - safe.bottom, "two rows of tiles are whole", JSON.stringify(g));
  const rail = g.tabs[1] - g.tabs[0], left = turn === 90;
  ok(rail <= Math.max(57, insets + 31) && (left ? g.tabs[0] === 0 : g.tabs[1] === w), "the tabs stand at the notch's side, no wider than it needs", JSON.stringify(g.tabs));
  ok(left ? g.icon[0] >= insets - 1 : g.icon[1] <= w - insets + 1, "their icons are clear of it", JSON.stringify(g.icon));
  for (const name of ["Files", /upload/i, /account/i]) ok(await pg.locator(".tabs").getByRole("button", { name }).count() === 1, `the ${name} tab has a name for a screen reader`);
  await clear("files");
  await pg.evaluate(() => document.querySelector(".card .sel").click());
  await pg.locator(".bulkbar").waitFor();
  ok(await pg.evaluate(() => document.querySelector(".bulkbar").offsetHeight) <= 62 + safe.bottom, "the selection bar is one line");
  await clear("selection");
  const cut = await unreachable(pg, ".bulkbar button", safe, 38);
  ok(!cut.length, "selection: every action can be pressed", cut.join(", "));
  await list(pg, "/files/photos/");
  const last = await pg.evaluate(() => { const r = document.querySelector(".grid.photos").getBoundingClientRect(); return [r.left, r.right]; });
  ok(left ? last[1] >= w - safe.right - 1 : last[0] <= 1, "photos go to the free edge", JSON.stringify(last));
  await card(pg, "IMG_20241103.jpg").dispatchEvent("click");
  await pg.locator("img.lb-media").waitFor();
  await pg.waitForTimeout(300);
  await clear("picture");
  await list(pg, "/files/movies/");
  await card(pg, "Wide 16x9.webm").dispatchEvent("click");
  await pg.locator("video").waitFor();
  await pg.waitForTimeout(800);
  await clear("video");
  await list(pg, "/files/music/");
  await card(pg, "01 - Song number 1.mp3").tap();
  await pg.locator(".player").waitFor();
  await pg.waitForTimeout(300);
  await clear("music");
  await list(pg, "/files/");
  await pg.locator("button[title=search]").first().tap();
  await pg.locator(".searchbox input").fill("img");
  await pg.keyboard.press("Enter");
  await pg.locator(".search-results").waitFor();
  await pg.waitForTimeout(500);
  await clear("search");
  await list(pg, "/files/docs/");
  await card(pg, "log.txt").dispatchEvent("click");
  await pg.waitForTimeout(800);
  await clear("text");
  await list(pg, "/files/docs/");
  await pg.locator("input[type=file]").first().setInputFiles([{ name: "sideways.txt", mimeType: "text/plain", buffer: Buffer.from("x" + turn + Math.random()) }]);
  await pg.locator(".upq").waitFor();
  await clear("upload list");
  for (const [what, item] of [["settings", "Settings"], ["control panel", "Control panel"]]) {
    await list(pg, "/files/");
    await pg.locator(".tabs button[title=account]").tap();
    await pg.waitForTimeout(200);
    await clear("account sheet");
    await pg.locator(".ctx-item", { hasText: item }).tap();
    await pg.waitForTimeout(500);
    await clear(what);
  }
  if (insets && turn === 90) {
    // turned round while open: same size, no resize event
    await list(pg, "/files/");
    await turnTo(cdp, w, h, 270);
    await pg.waitForTimeout(500);
    const r = await pg.evaluate(() => [document.documentElement.dataset.notch, document.querySelector(".tabs").getBoundingClientRect().right]);
    ok(r[0] === "right" && r[1] === w, "turned the other way round, the tabs follow the notch", JSON.stringify(r));
  }
  await ctx.close();
}

// Folders and files are one tile: the same box, with the name and the details at the same place,
// and nothing moves when the pictures arrive or do not come. Also at a computer's size.
if (!only || only === "tiles") for (const [w, h] of [[390, 844], [844, 390], [1440, 900]]) {
  for (const tileSize of ["s", "m", "l"]) {
    const set = JSON.stringify({ theme: "dark", tileSize });
    let ctx, pg;
    if (w < 1000) ({ ctx, pg } = await phonePage(b, { w, h, storage: { "cpp-settings": set } }));
    else {
      ctx = await b.newContext({ viewport: { width: w, height: h } });
      await ctx.addInitScript((v) => { if (location.protocol !== "about:") localStorage.setItem("cpp-settings", v); }, set);
      pg = await ctx.newPage();
    }
    watch(pg, `tiles ${w}×${h} ${tileSize}`);
    const held = [];
    let open = false;
    await pg.route(/[?&]th=/, (r) => (open ? r.continue() : held.push(r)));
    await list(pg, "/files/");
    // each tile's box, and its name and details from the tile's own corner
    const boxes = () => pg.evaluate(() => [...document.querySelectorAll(".card")].map((c) => {
      const o = c.getBoundingClientRect();
      const at = (x) => { const r = c.querySelector(x).getBoundingClientRect(); return [r.left - o.left, r.top - o.top, r.height].map((n) => Math.round(n * 2) / 2); };
      return { at: [o.left, o.top].map(Math.round), tile: [Math.round(o.width), Math.round(o.height), at(".thumb"), at(".name"), at(".sub")] };
    }));
    // off the screen they have an estimated height (content-visibility): measure them all drawn
    await pg.addStyleTag({ content: ".card { content-visibility: visible !important; }" });
    // a pixel apart is the same: a column's width is rarely a whole number of pixels
    const near = (a, z) => { const [x, y] = [a, z].map((v) => [v].flat(3)); return x.length === y.length && x.every((n, i) => Math.abs(n - y[i]) <= 1); };
    const same = (l) => l.every((x) => near(x.tile, l[0].tile));
    const wait = await boxes();
    ok(wait.length >= 7 && same(wait), `${w}×${h}, size ${tileSize}: folders and files are the same tile`, JSON.stringify([...new Set(wait.map((x) => JSON.stringify(x.tile)))]));
    open = true;
    // one picture does not come, the others do
    for (const [i, r] of held.entries()) await (i ? r.continue() : r.abort());
    await pg.waitForFunction(() => document.querySelectorAll(".card .thumb img").length >= 1, null, { timeout: 30000 }).catch(() => {});
    await pg.waitForTimeout(300);
    const got = await boxes(), pics = await pg.locator(".card .thumb img").count();
    ok(pics >= 1 && got.length === wait.length && got.every((x, i) => near([x.at, x.tile], [wait[i].at, wait[i].tile])), `${w}×${h}, size ${tileSize}: nothing moves when the pictures arrive`, `${pics} pictures ${JSON.stringify(got.filter((x, i) => JSON.stringify(x) !== JSON.stringify(wait[i])).slice(0, 2))}`);
    if (tileSize === "m") {
      await pg.evaluate(() => { document.querySelector(".card .sel").click(); });
      await pg.waitForTimeout(200);
      ok(same(await boxes()), `${w}×${h}: the same tiles while selecting`);
    }
    if (tileSize === "m") {
      await pg.evaluate(() => localStorage.setItem("cpp-settings", JSON.stringify({ view: "list" })));
      await ctx.addInitScript(() => localStorage.setItem("cpp-settings", JSON.stringify({ view: "list" })));
      await pg.goto(`${rig.base}/files/`);
      await pg.locator(".list tbody tr").nth(6).waitFor();
      await pg.waitForTimeout(600);
      // the picture or icon is centred in the same place, the names start on one line
      const rows = await pg.evaluate(() => [...document.querySelectorAll(".list tbody tr")].map((r) => {
        const i = r.querySelector(".c-icon :is(img, svg)").getBoundingClientRect(), n = r.querySelector(".name").getBoundingClientRect();
        return [Math.round((i.left + i.right) / 2), Math.round(n.left)].join();
      }));
      ok(new Set(rows).size === 1, `${w}×${h}, list: icons, pictures and names line up`, rows.join(" "));
    }
    await ctx.close();
  }
}
if (!only || only === "tiles") {
  // a picture replaced under the same name: its tile showed the old one until the page was loaded again
  const ctx = await b.newContext(), pg = await ctx.newPage();
  await list(pg, "/files/photos/");
  const src = () => card(pg, "IMG_20241108.jpg").locator("img").getAttribute("src", { timeout: 30000 });
  const old = await src();
  copyFileSync(join(rig.data, "photos/IMG_20241101.jpg"), join(rig.data, "photos/IMG_20241108.jpg"));
  const now = await pg.waitForFunction((o) => { const s = document.querySelector('.card:has([title="IMG_20241108.jpg"]) img')?.src; return s && s !== o; }, old, { timeout: 40000 }).then(() => true, () => false);
  ok(now, "a picture that changed gets a new preview");
  await ctx.close();
}

ok(!problems.length, "no page errors", problems.join(" | "));
await b.close();
rig.stop();
console.log(`${passes} passed, ${fails} failed`);
process.exit(fails ? 1 : 0);

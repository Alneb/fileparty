import { chromium } from "playwright-core";
import { chromiumPath } from "./chromium.mjs";

const b = await chromium.launch({ executablePath: chromiumPath() });
const pg = await b.newPage();
pg.on("console", (m) => console.log("[console]", m.type(), m.text()));
pg.on("pageerror", (e) => console.log("[pageerror]", e.message));

await pg.goto("http://localhost:8123/");
await pg.waitForSelector(".card, .list tr");
console.log("loaded; cards:", await pg.locator(".card").count());

// right-click the first folder card
await pg.locator(".card", { hasText: "docs" }).first().click({ button: "right" });
await pg.waitForSelector(".ctx", { timeout: 3000 });
console.log("ctx menu open, items:", await pg.locator(".ctx-item").count());

// try clicking "rename"
await pg.locator(".ctx-item", { hasText: "rename" }).click({ timeout: 3000 });
await pg.waitForTimeout(300);
console.log("after rename click: dialog visible =", await pg.locator(".dlg-wrap, .dlg").count(), "; ctx still open =", await pg.locator(".ctx").count());

await pg.keyboard.press("Escape"); // close the rename dialog
await pg.waitForTimeout(200);

// search test
await pg.fill(".searchbox input", "readme");
await pg.press(".searchbox input", "Enter");
await pg.waitForTimeout(500);
console.log("search results rows:", await pg.locator(".sr-list tr").count(), "err:", await pg.locator(".sr-err").textContent().catch(() => ""));

// click the hit: should navigate to /docs and preview readme.txt
await pg.locator(".sr-list tr").first().click();
await pg.waitForTimeout(600);
console.log("after hit click: hash =", await pg.evaluate(() => location.hash), "; editor/lightbox =", await pg.locator(".lightbox, .editor-wrap").count(), "; results gone =", (await pg.locator(".sr-list").count()) === 0);

await b.close();

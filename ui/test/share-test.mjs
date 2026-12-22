import { chromium } from "playwright-core";
import { chromiumPath } from "./chromium.mjs";

const b = await chromium.launch({ executablePath: chromiumPath() });
const pg = await b.newPage();
pg.on("pageerror", (e) => console.log("[pageerror]", e.message));

await pg.goto("http://localhost:8123/#/share/abc123/docs");
await pg.waitForSelector(".card, .list tr");

console.log("crumbs:", await pg.locator(".crumbs").innerText());

// backspace from /docs goes to share root, second backspace stays
await pg.keyboard.press("Backspace");
await pg.waitForTimeout(300);
const h1 = await pg.evaluate(() => location.hash);
await pg.keyboard.press("Backspace");
await pg.waitForTimeout(300);
const h2 = await pg.evaluate(() => location.hash);
console.log("after backspace x1:", h1, " x2:", h2);

// search inside share: should client-walk and find readme.txt (mock lists it everywhere)
await pg.fill(".searchbox input", "readme");
await pg.press(".searchbox input", "Enter");
await pg.waitForTimeout(800);
const rows = await pg.locator(".sr-list tr").count();
const firstPath = rows ? await pg.locator(".sr-path").first().innerText() : "-";
console.log("share search rows:", rows, "first sr-path:", firstPath);

await b.close();

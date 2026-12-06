// tiny fake copyparty: serves dist/ + answers ?ls and ?srch
import http from "node:http";
import { readFileSync, existsSync } from "node:fs";
import { join, extname } from "node:path";

const dist = new URL("../dist", import.meta.url).pathname;
const MIME = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" };

const ls = {
  dirs: [
    { name: "docs", href: "docs/", sz: 0, ext: "", dt: "2026-01-01 10:00", ts: 1, lead: "" },
    { name: "pics", href: "pics/", sz: 0, ext: "", dt: "2026-01-01 10:00", ts: 1, lead: "" },
  ],
  files: [
    { name: "readme.txt", href: "readme.txt", sz: 123, ext: "txt", dt: "2026-01-02 10:00", ts: 2, lead: "" },
    { name: "song.mp3", href: "song.mp3", sz: 999, ext: "mp3", dt: "2026-01-03 10:00", ts: 3, lead: "" },
  ],
  taglist: [],
  srvinf: "mock",
  acct: "ed",
  perms: ["read", "write", "move", "delete", "get", "admin"],
  logues: ["", ""],
  readmes: ["", ""],
};

http
  .createServer((req, res) => {
    const u = new URL(req.url, "http://x");
    const q = u.search.slice(1);
    if (q.startsWith("ls")) {
      res.setHeader("content-type", "application/json");
      return res.end(JSON.stringify(ls));
    }
    if (q.startsWith("srch")) {
      res.setHeader("content-type", "application/json");
      return res.end(JSON.stringify({ hits: [{ rp: "docs/readme.txt", sz: 123, ts: 2 }], trunc: false }));
    }
    if (q.startsWith("th=")) {
      res.statusCode = 404;
      return res.end("nope");
    }
    let p = u.pathname === "/" ? "/index.html" : u.pathname;
    const f = join(dist, p);
    if (existsSync(f)) {
      res.setHeader("content-type", MIME[extname(f)] || "application/octet-stream");
      return res.end(readFileSync(f));
    }
    res.setHeader("content-type", "text/html");
    res.end(readFileSync(join(dist, "index.html")));
  })
  .listen(8123, () => console.log("mock on :8123"));

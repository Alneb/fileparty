// PDFium (WebAssembly; EmbedPDF's build, the engine the user's atlas uses) in a worker: draws
// PDF pages for PdfViewer.svelte the same on every browser, phones included (a phone browser
// often shows nothing for a PDF in an <iframe>: one cause of the "gray background" seen in practice).
// Ported from atlas ui/src/lib/pdfium-worker.ts, reduced to what the viewer needs.
//
// The file is read through PDFium's custom-reader callback in 1 MiB pieces fetched with
// synchronous range requests (allowed in a worker), so opening a big PDF reads only the pieces
// the pages on screen need. Requests (all answered with the same `id`):
//   { op: "open", url }               → { pages, sizes: [[w, h] in points, …] }
//   { op: "page", url, page, px }     → { w, h, rgba } page (0-based) `px` pixels wide
//   { op: "text", url, page }         → { lines: [[x, y, w, h, text], …], links: [{ box, page | url }] }
//                                       in points, top-left origin
//   { op: "find", url, query, from }  → { matches: [{ page, boxes }], next } (next: page to go on from)
//   { op: "drop", url }               → (no reply) close it now
// `open` also answers `outline: [{ title, depth, page }]` (the PDF's bookmarks).
import { init } from "@embedpdf/pdfium";
import wasmUrl from "@embedpdf/pdfium/pdfium.wasm?url";

const CHUNK = 1 << 20;
const IDLE_MS = 30_000; // a document unused this long is closed (its pieces freed)
const FPDF_ANNOT = 0x01, FPDF_REVERSE_BYTE_ORDER = 0x10; // draw annotations; RGBA, not BGRA
const MAX_PX = 4096; // widest page bitmap (memory: 4096² × 4 bytes = 64 MiB)

let P;
const heap = () => P.pdfium.HEAPU8;
const ready = (async () => {
  const wasmBinary = await (await fetch(wasmUrl)).arrayBuffer();
  P = await init({ wasmBinary });
  P.PDFiumExt_Init();
})();

const docs = new Map(); // url → { handle, access, reader, pages, idle }

/// Synchronous GET of a byte range; also learns the length. A 200 (no ranges) is the whole file.
function fetchRange(url, from, to) {
  const x = new XMLHttpRequest();
  x.open("GET", url, false);
  x.setRequestHeader("Range", `bytes=${from}-${to}`);
  x.responseType = "arraybuffer";
  x.withCredentials = true; // ui/ may run on another origin than the files (API_BASE)
  x.send();
  if (x.status !== 200 && x.status !== 206) throw new Error(`HTTP ${x.status} reading the PDF`);
  const bytes = new Uint8Array(x.response);
  const total = Number(/\/(\d+)$/.exec(x.getResponseHeader("Content-Range") || "")?.[1]);
  return x.status === 200
    ? { bytes: bytes.subarray(from, to + 1), size: bytes.length }
    : { bytes, size: total };
}

function open(url) {
  const known = docs.get(url);
  if (known) return known;
  const M = P.pdfium;
  const pieces = new Map();
  const first = fetchRange(url, 0, CHUNK - 1);
  if (!(first.size > 0)) throw new Error("the PDF's length is unknown");
  pieces.set(0, first.bytes);
  const size = first.size;
  const piece = (i) => {
    let c = pieces.get(i);
    if (!c) pieces.set(i, (c = fetchRange(url, i * CHUNK, Math.min(size, (i + 1) * CHUNK) - 1).bytes));
    return c;
  };
  // int GetBlock(void* param, unsigned long position, unsigned char* buf, unsigned long size)
  const reader = M.addFunction((_param, pos, buf, len) => {
    try {
      pos >>>= 0; buf >>>= 0; len >>>= 0;
      for (let done = 0; done < len; ) {
        const at = pos + done, c = piece(Math.floor(at / CHUNK)), off = at % CHUNK;
        const n = Math.min(len - done, c.length - off);
        if (n <= 0) return 0;
        heap().set(c.subarray(off, off + n), buf + done);
        done += n;
      }
      return 1;
    } catch {
      return 0;
    }
  }, "iiiii");
  // FPDF_FILEACCESS { unsigned long m_FileLen; GetBlock*; void* m_Param }: 32-bit in wasm32
  const access = M.wasmExports.malloc(12);
  M.setValue(access, size, "i32");
  M.setValue(access + 4, reader, "i32");
  M.setValue(access + 8, 0, "i32");
  const handle = P.FPDF_LoadCustomDocument(access, "");
  if (!handle) {
    const err = P.FPDF_GetLastError();
    M.removeFunction(reader);
    M.wasmExports.free(access);
    // 4 = FPDF_ERR_PASSWORD
    throw new Error(err === 4 ? "this PDF is password-protected" : `PDFium could not open the PDF (error ${err})`);
  }
  const doc = { handle, access, reader, pages: P.FPDF_GetPageCount(handle) };
  docs.set(url, doc);
  return doc;
}

function close(url) {
  const d = docs.get(url);
  if (!d) return;
  docs.delete(url);
  clearTimeout(d.idle);
  P.FPDF_CloseDocument(d.handle);
  P.pdfium.removeFunction(d.reader);
  P.pdfium.wasmExports.free(d.access);
}

function touch(url, d) {
  clearTimeout(d.idle);
  d.idle = setTimeout(() => close(url), IDLE_MS);
}

function withPage(d, index, use) {
  const page = P.FPDF_LoadPage(d.handle, index);
  if (!page) throw new Error(`page ${index + 1} did not load`);
  try {
    return use(page);
  } finally {
    P.FPDF_ClosePage(page);
  }
}

// ---- memory helpers (PDFium writes into buffers we allocate) --------------------------------
function scratch(bytes, use) {
  const at = P.pdfium.wasmExports.malloc(bytes);
  try {
    return use(at);
  } finally {
    P.pdfium.wasmExports.free(at);
  }
}
const f32 = (at, n) => Array.from(new Float32Array(heap().buffer, at, n));
const f64 = (at, n) => Array.from(new Float64Array(heap().buffer, at, n));
/// A UTF-16LE string PDFium writes into a buffer sized by a first call (`get(buf, bytes)` → bytes).
function utf16(get) {
  const need = get(0, 0);
  if (need <= 2) return "";
  return scratch(need, (at) => {
    get(at, need);
    return P.pdfium.UTF16ToString(at);
  });
}
function withText(page, use) {
  const text = P.FPDFText_LoadPage(page);
  if (!text) throw new Error("the page's text did not load");
  try {
    return use(text);
  } finally {
    P.FPDFText_ClosePage(text);
  }
}

/// The bookmarks, depth first: [{ title, depth, page (0-based, or null) }]. Capped: a malformed
/// outline may loop.
const OUTLINE_MOST = 3000;
function outline(d) {
  const out = [];
  const walk = (parent, depth) => {
    for (let b = P.FPDFBookmark_GetFirstChild(d.handle, parent); b && out.length < OUTLINE_MOST; b = P.FPDFBookmark_GetNextSibling(d.handle, b)) {
      let dest = P.FPDFBookmark_GetDest(d.handle, b);
      if (!dest) {
        const act = P.FPDFBookmark_GetAction(b);
        if (act && P.FPDFAction_GetType(act) === 1) dest = P.FPDFAction_GetDest(d.handle, act); // 1 = GOTO
      }
      const page = dest ? P.FPDFDest_GetDestPageIndex(d.handle, dest) : -1;
      out.push({ title: utf16((buf, n) => P.FPDFBookmark_GetTitle(b, buf, n)).trim(), depth, page: page >= 0 ? page : null });
      if (depth < 8) walk(b, depth + 1);
    }
  };
  walk(0, 0);
  return out;
}

/// The page's text as lines for a selectable layer: [x, y, w, h, text] in points from the top
/// left, and its links (`pageLinks`). Characters go on one line while their boxes share a baseline band; a line break, a big
/// jump or a new band starts the next. (Rotated pages keep PDFium's unrotated positions.)
function textLines(d, index) {
  return withPage(d, index, (page) => {
    const ph = P.FPDF_GetPageHeightF(page);
    return withText(page, (text) => {
      const n = Math.max(0, P.FPDFText_CountChars(text));
      const lines = [];
      let cur = null;
      const flush = () => {
        if (cur && cur.s.trim()) lines.push([cur.l, ph - cur.t, cur.r - cur.l, cur.t - cur.b, cur.s]);
        cur = null;
      };
      scratch(32, (at) => {
        for (let i = 0; i < n; i++) {
          const code = P.FPDFText_GetUnicode(text, i);
          if (code === 10 || code === 13) { flush(); continue; }
          // FPDFText_GetCharBox(text, i, &left, &right, &bottom, &top): doubles
          if (!P.FPDFText_GetCharBox(text, i, at, at + 8, at + 16, at + 24)) continue;
          const [l, r, b, t] = f64(at, 4);
          const ch = String.fromCodePoint(code || 32);
          const empty = r - l <= 0 || t - b <= 0; // a generated space has no box
          if (cur && !empty) {
            const mid = (b + t) / 2, h = Math.max(1, cur.t - cur.b);
            if (mid < cur.b - h * 0.2 || mid > cur.t + h * 0.2 || l < cur.r - h * 2 || l > cur.r + h * 3) flush();
          }
          if (!cur) {
            if (empty) continue;
            cur = { l, r, b, t, s: "" };
          }
          cur.s += ch;
          if (!empty) {
            cur.l = Math.min(cur.l, l); cur.r = Math.max(cur.r, r);
            cur.b = Math.min(cur.b, b); cur.t = Math.max(cur.t, t);
          }
        }
      });
      flush();
      return { lines, links: pageLinks(d, page, text, ph) };
    });
  });
}

/// A destination's page (0-based), or null.
function destPage(d, dest) {
  if (!dest) return null;
  const p = P.FPDFDest_GetDestPageIndex(d.handle, dest);
  return p >= 0 ? p : null;
}
/// Where an action goes: { page } in this document or { url } (only http(s) and mailto: a PDF
/// must not be able to plant a javascript: link in the app's origin).
function actionTarget(d, action) {
  if (!action) return null;
  const type = P.FPDFAction_GetType(action);
  if (type === 1) {
    const page = destPage(d, P.FPDFAction_GetDest(d.handle, action)); // 1 = GOTO
    return page == null ? null : { page };
  }
  if (type === 3) { // 3 = URI: a NUL-ended ASCII string
    const need = P.FPDFAction_GetURIPath(d.handle, action, 0, 0);
    if (need <= 1) return null;
    const url = scratch(need, (at) => {
      P.FPDFAction_GetURIPath(d.handle, action, at, need);
      return new TextDecoder().decode(heap().slice(at, at + need - 1));
    });
    return safeUrl(url);
  }
  return null;
}
const safeUrl = (u) => (/^(https?:|mailto:)/i.test(String(u).trim()) ? { url: String(u).trim() } : null);

/// The page's links: its link annotations (to a page or an address) and addresses written as
/// plain text (as a browser's PDF viewer links them): [{ box: [x, y, w, h], page | url }].
function pageLinks(d, page, text, ph) {
  const out = [];
  const box = (l, t, r, b) => [Math.min(l, r), ph - Math.max(t, b), Math.abs(r - l), Math.abs(t - b)];
  // FPDFLink_Enumerate(page, &start, &link); FPDFLink_GetAnnotRect(link, &FS_RECTF{l, t, r, b})
  scratch(24, (at) => {
    new Int32Array(heap().buffer, at, 1)[0] = 0;
    for (let guard = 0; guard < 2000 && P.FPDFLink_Enumerate(page, at, at + 4); guard++) {
      const link = new Int32Array(heap().buffer, at + 4, 1)[0];
      if (!link || !P.FPDFLink_GetAnnotRect(link, at + 8)) continue;
      const [l, t, r, b] = f32(at + 8, 4);
      const dp = destPage(d, P.FPDFLink_GetDest(d.handle, link));
      const to = dp != null ? { page: dp } : actionTarget(d, P.FPDFLink_GetAction(link));
      if (to) out.push({ box: box(l, t, r, b), ...to });
    }
  });
  const web = P.FPDFLink_LoadWebLinks(text);
  if (web) {
    try {
      scratch(32, (at) => {
        for (let i = 0, k = P.FPDFLink_CountWebLinks(web); i < k && i < 500; i++) {
          // FPDFLink_GetURL(web, i, buf, count in UTF-16 units) → units written
          const to = safeUrl(utf16((buf, bytes) => P.FPDFLink_GetURL(web, i, buf, bytes / 2) * 2));
          if (!to) continue;
          for (let r = 0, rs = P.FPDFLink_CountRects(web, i); r < rs; r++) {
            if (!P.FPDFLink_GetRect(web, i, r, at, at + 8, at + 16, at + 24)) continue;
            const [l, t, rr, b] = f64(at, 4);
            out.push({ box: box(l, t, rr, b), ...to });
          }
        }
      });
    } finally {
      P.FPDFLink_CloseWebLinks(web);
    }
  }
  return out;
}

/// Matches of `query` (case-insensitive) from page `from` on, for about FIND_BUDGET_MS so a long
/// document answers in pieces: { matches: [{ page, boxes: [[x, y, w, h]] }], next }.
const FIND_BUDGET_MS = 150;
function find(d, query, from) {
  const matches = [];
  if (!query) return { matches, next: null };
  const t0 = performance.now();
  const bytes = (query.length + 1) * 2;
  return scratch(bytes, (q) => {
    P.pdfium.stringToUTF16(query, q, bytes);
    for (let i = from; i < d.pages; i++) {
      if (i > from && performance.now() - t0 > FIND_BUDGET_MS) return { matches, next: i };
      withPage(d, i, (page) => {
        const ph = P.FPDF_GetPageHeightF(page);
        withText(page, (text) => {
          const h = P.FPDFText_FindStart(text, q, 0, 0);
          if (!h) return;
          try {
            scratch(32, (at) => {
              while (P.FPDFText_FindNext(h)) {
                const start = P.FPDFText_GetSchResultIndex(h), count = P.FPDFText_GetSchCount(h), boxes = [];
                for (let r = 0, rs = P.FPDFText_CountRects(text, start, count); r < rs; r++) {
                  // FPDFText_GetRect(text, r, &left, &top, &right, &bottom): doubles
                  if (!P.FPDFText_GetRect(text, r, at, at + 8, at + 16, at + 24)) continue;
                  const [l, t, rr, b] = f64(at, 4);
                  boxes.push([Math.min(l, rr), ph - Math.max(t, b), Math.abs(rr - l), Math.abs(t - b)]);
                }
                if (boxes.length) matches.push({ page: i, boxes });
              }
            });
          } finally {
            P.FPDFText_FindClose(h);
          }
        });
      });
    }
    return { matches, next: null };
  });
}

function sizes(d) {
  const out = [];
  for (let i = 0; i < d.pages; i++)
    out.push(withPage(d, i, (p) => [P.FPDF_GetPageWidthF(p), P.FPDF_GetPageHeightF(p)]));
  return out;
}

/// Page `index` `px` pixels wide, on white, as RGBA.
function draw(d, index, px) {
  return withPage(d, index, (page) => {
    const pw = P.FPDF_GetPageWidthF(page), ph = P.FPDF_GetPageHeightF(page);
    let w = Math.max(1, Math.min(MAX_PX, Math.round(px)));
    let h = Math.max(1, Math.round((w * ph) / pw));
    // Bound the longest side, not just the width: a tall MediaBox at the 4096 px width cap
    // would otherwise allocate w*h*4 far past the 64 MiB the square case costs.
    const k = Math.max(w, h) / MAX_PX;
    if (k > 1) {
      w = Math.max(1, Math.round(w / k));
      h = Math.max(1, Math.round(h / k));
    }
    const bmp = P.FPDFBitmap_Create(w, h, 1);
    try {
      P.FPDFBitmap_FillRect(bmp, 0, 0, w, h, 0xffffffff);
      P.FPDF_RenderPageBitmap(bmp, page, 0, 0, w, h, 0, FPDF_ANNOT | FPDF_REVERSE_BYTE_ORDER);
      const at = P.FPDFBitmap_GetBuffer(bmp), stride = P.FPDFBitmap_GetStride(bmp);
      const rgba = new Uint8Array(w * h * 4);
      for (let y = 0; y < h; y++) rgba.set(heap().subarray(at + y * stride, at + y * stride + w * 4), y * w * 4);
      return { w, h, rgba: rgba.buffer };
    } finally {
      P.FPDFBitmap_Destroy(bmp);
    }
  });
}

// One request at a time (PDFium is single-threaded); the newest page requests first, so
// scrolling quickly draws what is on screen now rather than what was passed on the way.
const queue = [];
let pumping = false;
function pump() {
  const m = queue.pop();
  if (!m) {
    pumping = false;
    return;
  }
  try {
    const d = open(m.url);
    touch(m.url, d);
    if (m.op === "open") postMessage({ id: m.id, pages: d.pages, sizes: sizes(d), outline: outline(d) });
    else if (m.op === "text") postMessage({ id: m.id, ...textLines(d, m.page) });
    else if (m.op === "find") postMessage({ id: m.id, ...find(d, m.query, m.from || 0) });
    else {
      const r = draw(d, m.page, m.px);
      postMessage({ id: m.id, ...r }, [r.rgba]);
    }
  } catch (e) {
    postMessage({ id: m.id, error: String(e?.message || e) });
  }
  setTimeout(pump, 0);
}

onmessage = async ({ data: m }) => {
  if (m.op === "cancel") {
    const i = queue.findIndex((q) => q.id === m.target);
    if (i >= 0) {
      postMessage({ id: m.target, error: "cancelled" });
      queue.splice(i, 1);
    }
    return;
  }
  try {
    await ready;
  } catch (e) {
    postMessage({ id: m.id, error: "PDFium did not load: " + (e?.message || e) });
    return;
  }
  if (m.op === "drop") {
    close(m.url);
    return;
  }
  queue.push(m);
  if (!pumping) {
    pumping = true;
    setTimeout(pump, 0);
  }
};

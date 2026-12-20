// The PDFium worker (pdfium-worker.js) seen from the page: one worker for every PDF, ended a
// minute after its last request (browsers give a worker's memory back only when it ends).
// Ported from atlas ui/src/lib/pdfium.ts.

const IDLE_MS = 60_000;
let worker = null;
let next = 1;
let idle;
const waiting = new Map();

function start() {
  if (worker) return worker;
  const w = new Worker(new URL("./pdfium-worker.js", import.meta.url), { type: "module" });
  w.onmessage = ({ data }) => {
    const p = waiting.get(data.id);
    waiting.delete(data.id);
    if (p) data.error ? p.fail(new Error(data.error)) : p.ok(data);
    if (!waiting.size) {
      clearTimeout(idle);
      idle = setTimeout(stop, IDLE_MS);
    }
  };
  // the wasm failed to load, or the worker died: everything waiting fails (the viewer falls back)
  w.onerror = (e) => {
    e.preventDefault();
    const err = new Error(`the PDF engine failed: ${e.message || "it did not start"}`);
    stop();
    for (const p of waiting.values()) p.fail(err);
    waiting.clear();
  };
  return (worker = w);
}

function stop() {
  worker?.terminate();
  worker = null;
}

function ask(m, signal) {
  clearTimeout(idle);
  const w = start();
  const id = next++;
  signal?.addEventListener("abort", () => worker?.postMessage({ op: "cancel", target: id }), { once: true });
  return new Promise((ok, fail) => {
    waiting.set(id, { ok, fail });
    w.postMessage({ ...m, id });
  });
}

// the worker resolves URLs against its own script: hand it an absolute one
const abs = (u) => new URL(u, document.baseURI).href;

/// { pages, sizes: [[w, h] points], outline: [{ title, depth, page }] } of the PDF at `url`.
export function pdfOpen(url) {
  return ask({ op: "open", url: abs(url) });
}

/// Page `page` (0-based) `px` pixels wide, as an ImageBitmap.
export async function pdfPage(url, page, px, signal) {
  const r = await ask({ op: "page", url: abs(url), page, px }, signal);
  return createImageBitmap(new ImageData(new Uint8ClampedArray(r.rgba), r.w, r.h));
}

/// Page `page`'s text as lines [[x, y, w, h, text]] (points from the top left), for selection,
/// and its links [{ box: [x, y, w, h], page | url }].
export async function pdfText(url, page, signal) {
  const r = await ask({ op: "text", url: abs(url), page }, signal);
  return { lines: r.lines, links: r.links || [] };
}

/// Matches of `query` from page `from`: { matches: [{ page, boxes: [[x, y, w, h]] }], next }:
/// `next` is the page to ask from for more (null: the end); each answer is a time-boxed slice.
export function pdfFind(url, query, from, signal) {
  return ask({ op: "find", url: abs(url), query, from }, signal);
}

/// Close the document in the worker now (the viewer closed).
export function pdfDrop(url) {
  worker?.postMessage({ op: "drop", url: abs(url), id: 0 });
}

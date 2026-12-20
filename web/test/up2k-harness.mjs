// Shared harness for the up2k tests: browser shims + fault injection.
//
// api.js is browser code, so the handful of globals it touches at module scope
// must exist BEFORE it is imported. Node 24 already provides fetch, Blob, File
// and crypto.subtle, so only the DOM-ish bits need faking.
//
// Import this module, call installShims(SERVER), and only THEN dynamic-import
// ../src/lib/api.js — a static import would be hoisted above the shim call.

import { randomBytes } from "node:crypto";

// ---- fault injection -------------------------------------------------------
// Reproduces what a flaky reverse proxy does to uploads. `mode` matters a lot:
//
//   "drop"   the request never reaches copyparty (proxy died before upstream).
//   "after"  copyparty DOES receive and write the chunk, but the client is told
//            it failed. The retry then hits "already got that" / "already being
//            written to" — this is the nasty one, and the reason those two
//            server replies must be treated as benign rather than as errors.
//   "status" copyparty receives it and answers 5xx.
//
// Only binary chunk POSTs are faulted by default; set `handshakes` to also
// fault the JSON handshake.
export const FAULT = {
  rate: 0,            // 0..1 probability per eligible request
  modes: ["drop", "after", "status"],
  status: 502,
  handshakes: false,
  _hits: 0,
  _eligible: 0,
  get hits() { return this._hits; },
  get eligible() { return this._eligible; },
  reset(rate = 0, modes) {
    this.rate = rate;
    if (modes) this.modes = modes;
    this._hits = 0;
    this._eligible = 0;
  },
};

// what the client actually put on the wire, for tests that assert on it
export const WIRE = { posts: [], maxChunksPerPost: 0, statuses: [], reset() {
  this.posts = []; this.maxChunksPerPost = 0; this.statuses = [];
} };

const store = (obj = {}) => ({
  getItem: (k) => (k in obj ? obj[k] : null),
  setItem: (k, v) => { obj[k] = String(v); },
  removeItem: (k) => { delete obj[k]; },
});

export function installShims(SERVER) {
  globalThis.location = {
    search: "", hash: "", pathname: "/ui/", href: SERVER + "/ui/", hostname: "127.0.0.1",
  };
  globalThis.history = { replaceState() {} };
  // resolveBase() checks localStorage BEFORE import.meta.env, so seeding
  // "cpp-server" points the client at the test server without patching source.
  globalThis.localStorage = store({ "cpp-server": SERVER });
  globalThis.sessionStorage = store();
  globalThis.XMLHttpRequest = XHR;
  globalThis.window = { crypto: globalThis.crypto };
  // api.js imports settings.svelte.js (date format), whose `$state(...)` is a Svelte rune the
  // compiler normally rewrites; plain node has none, and without this the import threw
  // "$state is not defined" (the test was broken from session 006's settings panel until this).
  // A plain object is all the upload code needs.
  globalThis.$state ??= (x) => x;
}

class XHR {
  constructor() {
    this.upload = {};
    this.withCredentials = false;
    this.status = 0;
    this.responseText = "";
    this.timeout = 0;
    this._headers = {};
    this._aborted = false;
    this._binary = false;
  }
  open(method, url) { this._method = method; this._url = url; }
  setRequestHeader(k, v) {
    this._headers[k] = v;
    if (k === "X-Up2k-Hash") {
      this._binary = true;
      // header is "<full-hash>" or "<full-hash>,<plen>,<packed-prefixes>"
      const p = v.split(",");
      const n = p.length === 3 ? 1 + p[2].length / parseInt(p[1], 10) : 1;
      WIRE.posts.push(n);
      WIRE.maxChunksPerPost = Math.max(WIRE.maxChunksPerPost, n);
    }
  }
  overrideMimeType() {}
  abort() { this._aborted = true; this._ctl?.abort(); }
  send(body) {
    this._ctl = new AbortController();
    const size = body?.size ?? (body?.byteLength || 0);
    const eligible = FAULT.rate > 0 && (this._binary || FAULT.handshakes);
    if (eligible) FAULT._eligible++;
    const fault = eligible && Math.random() < FAULT.rate
      ? FAULT.modes[Math.floor(Math.random() * FAULT.modes.length)]
      : null;

    if (fault) FAULT._hits++;

    if (fault === "drop") {
      // never reaches the server
      queueMicrotask(() => this.onerror?.());
      return;
    }

    fetch(this._url, {
      method: this._method, headers: this._headers, body,
      signal: this._ctl.signal, duplex: "half",
    }).then(async (res) => {
      this.status = res.status;
      this.responseText = await res.text();
      WIRE.statuses.push(res.status);
      if (fault === "after") return this.onerror?.();   // server got it; client told otherwise
      if (fault === "status") { this.status = FAULT.status; this.responseText = "injected fault"; }
      this.upload.onprogress?.({ loaded: size, total: size, lengthComputable: true });
      this.onload?.();
    }).catch(() => {
      if (this._aborted) this.onabort?.();
      else this.onerror?.();
    });
  }
}

// ---- content helpers -------------------------------------------------------
// Every run uses its own random folder AND random content: copyparty dedups by
// content hash server-wide, so fixed bytes make a second run upload nothing at
// all and the chunk-protocol assertions silently stop testing anything.
export function newRun(prefix = "s") {
  return prefix + randomBytes(4).toString("hex");
}

const blocks = new Map();
export const block = (tag, mib = 1) => {
  const k = tag + ":" + mib;
  if (!blocks.has(k)) blocks.set(k, randomBytes(mib * 1024 * 1024));
  return blocks.get(k);
};
export { randomBytes };

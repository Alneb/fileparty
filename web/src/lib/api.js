// Thin client for the copyparty HTTP API.
// Reference: https://github.com/9001/copyparty/blob/hovudstraum/docs/devnotes.md#http-api
//
// copyparty's "API" is just its normal URLs driven by query params. A share
// link is an ordinary path under the configured share prefix (--shr, e.g.
// /share/<key>/...), so the recipient view is plain `?ls` on that path; the
// returned `perms` array tells us what the viewer is allowed to do.

// ---- where the server lives -------------------------------------------------
// The client calls copyparty directly — no proxy. Resolution order:
//   1. ?server=https://host:3923 in the page URL (persisted to localStorage;
//      ?server= with an empty value clears it)
//   2. VITE_COPYPARTY_SERVER at build/dev time (.env / shell)
//   3. same origin (the SPA is served from a copyparty volume)
// For cross-origin use, start copyparty with:  --acao '*' --allow-csrf
import { fmtTs, settings } from "./settings.svelte.js";
//
// `?server=` comes from a link anyone can send, and everything the app does goes to that server,
// the password of the sign-in form included. So a link may not switch servers silently: a new
// server is adopted only after the user confirms it, and only an http(s) address
// (docs/SECURITY.md). The stored value is checked again when read.

/// `v` as a clean `scheme://host[:port][/path]` (no trailing slash), or "" when it is not an
/// http(s) URL without credentials.
export function cleanServer(v) {
  let u;
  try {
    u = new URL(String(v ?? ""));
  } catch {
    return "";
  }
  if (u.protocol !== "https:" && u.protocol !== "http:") return "";
  if (u.username || u.password) return "";
  return u.origin + u.pathname.replace(/\/+$/, "");
}

function resolveBase() {
  const qs = new URLSearchParams(location.search);
  const override = qs.get("server");
  if (override !== null) {
    const want = cleanServer(override);
    const had = cleanServer(localStorage.getItem("cpp-server"));
    if (override === "") localStorage.removeItem("cpp-server");
    else if (!want) console.warn("ignored ?server: not an http(s) address:", override);
    else if (want === had) {
      // already in use: nothing to ask
    } else if (typeof confirm === "function" &&
      confirm(`This link points the app at another server:\n\n${want}\n\nEverything you open, upload or sign in with goes there. Use it?`)) {
      localStorage.setItem("cpp-server", want);
    }
  }
  const stored = cleanServer(localStorage.getItem("cpp-server"));
  if (stored) return stored;
  const env = import.meta.env?.VITE_COPYPARTY_SERVER;
  if (env) return env.replace(/\/$/, "");
  return ""; // same origin
}

export const API_BASE = resolveBase();
export const CROSS_ORIGIN = API_BASE !== "";


// Cross-origin cookies are unreliable (third-party cookie blocking), so when
// the user logs in we keep the password and append it as ?pw= to every URL —
// copyparty accepts that on all endpoints, including <img>/<video> loads.
// a ?pw= on the app URL itself works like copyparty's: adopt it, then scrub
// it from the address bar so it doesn't end up in bookmarks/history
// supported in both positions: /ui/?pw=x#/path and /ui/#/path?pw=x
let _urlPw = new URLSearchParams(location.search).get("pw");
if (_urlPw) {
  sessionStorage.setItem("cpp-pw", _urlPw);
  const usp = new URLSearchParams(location.search);
  usp.delete("pw");
  const qs = usp.toString();
  history.replaceState(null, "", location.pathname + (qs ? "?" + qs : "") + location.hash);
} else {
  const m = location.hash.match(/([?&])pw=([^&]*)/);
  if (m) {
    // trailing slash is URL habit (".../?pw=xxx/"), not part of the password
    _urlPw = decodeURIComponent(m[2]).replace(/\/+$/, "");
    sessionStorage.setItem("cpp-pw", _urlPw);
    const h = location.hash.replace(m[0], m[1] === "?" ? "?" : "").replace("?&", "?").replace(/[?&]$/, "");
    history.replaceState(null, "", location.pathname + location.search + h);
  }
}
let PW = sessionStorage.getItem("cpp-pw") || "";
export function setPw(pw) {
  PW = pw || "";
  if (PW) sessionStorage.setItem("cpp-pw", PW);
  else sessionStorage.removeItem("cpp-pw");
}

export class AuthError extends Error {
  constructor(message = "password required") {
    super(message);
    this.name = "AuthError";
  }
}

// An auth gateway in front of copyparty (e.g. Authelia) intercepted the
// request: it answered with a redirect to its login portal (or the portal
// HTML itself) instead of letting copyparty respond.
// The server refused this upload for good (name taken with "skip", too big, disk full, folder
// gone): retrying or falling back to bput would only be refused again.
export class RefusedError extends Error {
  constructor(message) {
    super(message);
    this.name = "RefusedError";
  }
}

// The upload handshake got no answer before its deadline. The server may still be working on
// it: a handshake for content it already has copies the file before replying, which takes
// minutes on a filesystem without reflinks. Falling back to bput (or re-sending the handshake)
// would then upload or copy the same file a second time, so this ends the attempt; retrying
// later finds the finished file.
export class HandshakeStalledError extends Error {
  constructor(message) {
    super(message);
    this.name = "HandshakeStalledError";
  }
}

export class GatewayAuthError extends Error {
  constructor(message = "blocked by the auth gateway — log in first") {
    super(message);
    this.name = "GatewayAuthError";
  }
}

// URL of the SSO portal to send the user to, with a return-url back here.
// Override once with ?authportal=https://auth.example.com (persisted), else
// guess the Authelia convention: auth.<parent-domain>.
//
// The override comes from a URL anyone can send, and it ends up in `location.href`, so it is
// checked when stored *and* when used (an older build stored it unchecked):
//  - http(s) only: `?authportal=javascript:…` would otherwise run in this origin at the next
//    log in / log out (a stored XSS planted by one click on a link);
//  - on this site only (this host, its parent domain, or a sibling under it, like Authelia's
//    `auth.<parent>`): a foreign portal would be a ready-made phishing page for the password.
// See docs/SECURITY.md.

/// The site of a host name: the name minus its first label (`files.example.org` →
/// `example.org`); a two-label name or an IP address is its own site.
function siteOf(host) {
  const p = host.split(".");
  if (p.length <= 2 || /^\d+$/.test(p[p.length - 1]) || host.startsWith("[")) return host;
  return p.slice(1).join(".");
}

/// The stored portal override as a clean `scheme://host[:port]/path` (no trailing slash), or
/// "" when there is none or it fails the rules above.
export function portalOverride(v = localStorage.getItem("cpp-auth-portal")) {
  if (!v) return "";
  let u;
  try {
    u = new URL(v);
  } catch {
    return "";
  }
  if (u.protocol !== "https:" && u.protocol !== "http:") return "";
  if (u.username || u.password) return "";
  const here = location.hostname;
  const site = siteOf(here);
  const h = u.hostname;
  if (h !== here && h !== site && !h.endsWith("." + site)) return "";
  return u.origin + u.pathname.replace(/\/+$/, "");
}

// Authelia's logout, coming back here. Signed in through the SSO gateway, clearing
// copyparty's own cookie is not a log-out: the next request carries the identity again.
export function authLogoutUrl() {
  const rd = encodeURIComponent(location.origin + location.pathname);
  const cfg = portalOverride();
  if (cfg) return cfg + "/logout?rd=" + rd;
  return `https://auth.${siteOf(location.hostname)}/logout?rd=${rd}`;
}

export function authPortalUrl() {
  const rd = encodeURIComponent(location.href);
  const cfg = portalOverride();
  if (cfg) return cfg + "/?rd=" + rd;
  return `https://auth.${siteOf(location.hostname)}/?rd=${rd}`;
}
{
  const ap = new URLSearchParams(location.search).get("authportal");
  if (ap === "") localStorage.removeItem("cpp-auth-portal");
  else if (ap && portalOverride(ap)) localStorage.setItem("cpp-auth-portal", portalOverride(ap));
  else if (ap) console.warn("ignored ?authportal: not an http(s) address on this site:", ap);
}

// Name of the shares prefix (copyparty --shr, default "/share"). Override
// once with ?shr=<name> (persisted), since the server doesn't expose it.
// Only plain path segments are kept: the prefix is put into links as `"/" + shr + "/" + key`,
// and a `\host` or `/host` there would make that a link to another site.
export function cleanShr(s) {
  const v = String(s ?? "").replace(/^\/+|\/+$/g, "");
  const ok = /^[A-Za-z0-9._~-]+(\/[A-Za-z0-9._~-]+)*$/.test(v) && !v.split("/").some((x) => x === "." || x === "..");
  return ok ? v : "";
}
export function shrPrefix() {
  return cleanShr(localStorage.getItem("cpp-shr")) || "share";
}
{
  const s = new URLSearchParams(location.search).get("shr");
  if (s === "") localStorage.removeItem("cpp-shr");
  else if (cleanShr(s)) localStorage.setItem("cpp-shr", cleanShr(s));
}

// Folder the app opens when no path is given. Defaults to the server root, but
// a deployment that serves this SPA from the root volume (copyparty `h` perm)
// has no listing there, so it needs to point at a data volume instead:
//   ?root=files   -> persisted, app opens /files
//   ?root=        -> clears it
export function defaultRoot() {
  return localStorage.getItem("cpp-root") || "/";
}
{
  const r = new URLSearchParams(location.search).get("root");
  if (r === "") localStorage.removeItem("cpp-root");
  else if (r) localStorage.setItem("cpp-root", "/" + r.replace(/^\/+|\/+$/g, ""));
}

// If vpath is inside a share (/<shr>/<key>/...), return the share's root
// vpath ("/<shr>/<key>"), else null.
// The share prefix itself (`/share/`): not a folder, only the parent of share links.
export function isShareBase(vpath) {
  const segs = vpath.split("/").filter(Boolean);
  return segs.length === 1 && segs[0] === shrPrefix();
}

export function shareRoot(vpath) {
  const segs = vpath.split("/").filter(Boolean);
  if (segs.length >= 2 && segs[0] === shrPrefix()) return "/" + segs[0] + "/" + segs[1];
  return null;
}

// Join the API base with a server-absolute vpath ("/foo/bar/") and a query.
export function url(vpath, query = "") {
  let p = vpath.startsWith("/") ? vpath : "/" + vpath;
  // encode each path segment but keep the slashes
  p = p
    .split("/")
    .map((s) => encodeURIComponent(s))
    .join("/");
  let q = query ? (query.startsWith("?") ? query : "?" + query) : "";
  // never inside a share: the server knows a share visitor by the share's own unlock cookie
  // (unlockShare), and a password in a share URL would end up in history and logs
  if (PW && !q.includes("pw=") && !shareRoot(vpath)) q += (q ? "&" : "?") + "pw=" + encodeURIComponent(PW);
  return API_BASE + p + q;
}

// Direct-download URL for a single file.
export function fileUrl(vpath) {
  return url(vpath, "");
}
export function downloadUrl(vpath) {
  return url(vpath, "?dl");
}

// Thumbnail URL. fmt: "w" (webp, what copyparty's own UI requests) or "j"
// (jpeg). A bare `?th` with no format can 500 on some servers.
export function thumbUrl(vpath, fmt = "w") {
  return url(vpath, `?th=${fmt}`);
}

/// Whether the server has a real picture at `src` (a thumbnail URL): a raster image. For what
/// it cannot make a preview of (a format it cannot convert, a song without embedded cover art)
/// upstream answers a 200 SVG placeholder icon, fileparty a placeholder or a 404, and none of
/// those is a photo or a cover. The probe fills the browser cache, so an <img> with the same
/// URL then loads without a second download.
export async function isRealPicture(src) {
  try {
    const r = await fetch(src, { credentials: "include" });
    const ct = r.headers.get("content-type") || "";
    return r.ok && /^image\//.test(ct) && !/svg/.test(ct);
  } catch {
    return false;
  }
}

// Archive-download URL for the current folder (or a share root).
export function archiveUrl(vpath, fmt = "zip") {
  return url(vpath, "?" + archiveQuery(fmt));
}

/// The query for a "zip" or "tar" download, in the flavour the settings pick (zipKind: names
/// for old Windows tools / CRC first; tarKind: pax, gz, bz2, xz). Upstream's `?zip=` / `?tar=`.
export function archiveQuery(fmt) {
  const k = fmt === "tar" ? settings.tarKind : settings.zipKind;
  return k ? `${fmt}=${k}` : fmt;
}

async function req(vpath, query, opts = {}) {
  const full = url(vpath, query);
  const ctrl = new AbortController();
  // chain a caller-supplied AbortSignal into our timeout controller so
  // callers can cancel an in-flight request when their view is torn down
  if (opts.signal) {
    if (opts.signal.aborted) ctrl.abort();
    else opts.signal.addEventListener("abort", () => ctrl.abort(), { once: true });
  }
  const wait = opts.wait ?? 20000;
  const timer = setTimeout(() => ctrl.abort(), wait);
  let res;
  try {
    // manual: a redirect here is never copyparty — it's an auth gateway
    // (Authelia) bouncing us to its login portal, which we must detect
    // instead of letting the cross-origin follow blow up as a CORS error.
    res = await fetch(full, {
      credentials: "include",
      redirect: "manual",
      ...opts,
      signal: ctrl.signal,
    });
  } catch (e) {
    if (e.name === "AbortError")
      throw new Error(`request timed out after ${wait / 1000}s: ${full} (the server did not answer: is fileparty up?)`);
    // network error / CORS / connection refused all land here as TypeError
    throw new Error(
      `could not reach the server at "${full}". ` +
        `Check that fileparty is running and reachable. (${e.message})`
    );
  } finally {
    clearTimeout(timer);
  }
  if (res.type === "opaqueredirect" || (res.status >= 300 && res.status < 400))
    throw new GatewayAuthError();
  // 401/403 without a redirect is copyparty denying access — the gateway
  // (Authelia) always answers with a redirect to its portal instead.
  if (res.status === 401 || res.status === 403) throw new AuthError();
  return res;
}

// List a folder. Returns the raw copyparty ?ls JSON plus a normalized view.
//
// Top-level keys (from httpcli.py): dirs, files, taglist, srvinf, acct,
// perms, cfg, logues, readmes.
// Each dir/file entry: { name, href, sz, ext, dt, ts, lead, tags? }
export async function list(vpath, { dots = false } = {}) {
  const q = "?ls" + (dots ? "&dots" : "");
  // trailing slash so copyparty never needs a folder redirect (which we
  // would misread as a gateway redirect now that redirects aren't followed)
  const p = vpath.endsWith("/") ? vpath : vpath + "/";
  const res = await req(p, q, { headers: { Accept: "application/json" } });
  // a dead share link (expired, deleted, never existed): the server's own words say what
  // happened, which is all a visitor can do anything with
  if (res.status === 404 && shareRoot(p)) {
    const j = await res.json().catch(() => null);
    if (j?.error && /share link/.test(j.error)) throw new Error(j.error);
  }
  if (!res.ok) {
    const err = new Error(`list ${vpath} failed: HTTP ${res.status}`);
    err.status = res.status;
    throw err;
  }
  // a 200 that isn't JSON: could be the gateway's portal page, or copyparty
  // showing an HTML page for a folder we can't ?ls. Only blame the gateway
  // when the page actually looks like it (copyparty pages name themselves).
  const ct = res.headers.get("content-type") || "";
  if (!ct.includes("json")) {
    const t = await res.text().catch(() => "");
    if (/copyparty/i.test(t)) throw new AuthError();
    // A 200 carrying HTML is NOT by itself an auth problem. Real auth gateways
    // answer with a redirect (caught above) or an obvious login page. Blaming
    // auth for everything else produces a flatly wrong "login required" on the
    // commonest case: a path served by a volume with copyparty's `h` (html)
    // permission, which returns index.html and ignores ?ls entirely.
    if (/<form|type=["']?password|sign[ -]?in|log[ -]?in|authelia|authentik|oauth|keycloak/i.test(t))
      throw new GatewayAuthError();
    throw new Error(
      `"${vpath}" did not return a folder listing (server sent ${ct || "a non-JSON response"}). ` +
      `If this path is served by a volume with the "h" permission it returns index.html ` +
      `instead of a listing — browse a data volume instead, or set the default folder with ?root=`
    );
  }
  const data = await res.json();
  if (data?.cfg) captureCfg(data.cfg);
  return {
    raw: data,
    perms: data.perms || [],
    // fileparty: this account may use the Downloads page
    fetch: !!data.fetch,
    dirs: (data.dirs || []).map((e) => normalize(e, vpath, true)),
    files: (data.files || []).map((e) => normalize(e, vpath, false)),
    taglist: data.taglist || [],
    readmes: data.readmes || ["", ""],
    logues: data.logues || ["", ""],
    // HTML from the server (escaped name, "</span> // <span>" separators): shown as text
    srvinf: unescapeHtml((data.srvinf || "").replace(/<[^>]*>/g, "")).trim(),
    acct: data.acct || "*",
    cfg: data.cfg || null,
  };
}

// Upload batch policy from cfg.u2sz, upstream's `--u2sz` format: "target,max" MiB, or one number
// for both (default "64,96"). target = preferred bytes per POST (stitched chunks); max = hard
// cap per request (Cloudflare's limit is 100 MB). up2k.js reads it the same way.
let _u2sz = { tgt: 64, max: 96 };
export function parseU2sz(raw) {
  const parts = String(raw || "").split(",").map((x) => parseInt(x, 10));
  if (!parts.length || !(parts[0] > 0)) return null;
  const tgt = parts[0];
  const max = parts.length > 1 && parts[1] > 0 ? Math.max(parts[1], tgt) : tgt;
  return { tgt, max };
}
function captureCfg(cfg) {
  const p = parseU2sz(cfg.u2sz);
  if (p) _u2sz = p;
}

function normalize(e, parent, isDir) {
  // Some copyparty versions omit `name`/`dt` and only send `href` (relative to
  // the listed folder, percent-encoded, sometimes with a ?k=/?zip= query). So
  // derive a clean display name + server-absolute vpath ourselves.
  const name = e.name != null ? e.name : nameFromHref(e.href);
  const vpath = joinVpath(parent, name);
  const ext = (e.ext && e.ext !== "---" ? e.ext : extOf(name)) || "";
  return {
    name,
    isDir,
    vpath,
    href: e.href,
    sz: e.sz ?? 0,
    ext,
    dt: e.dt || (e.ts ? fmtTs(e.ts) : ""),
    ts: e.ts || 0,
    tags: e.tags || {},
    kind: isDir ? "dir" : fileKind(name, ext),
  };
}

function nameFromHref(href = "") {
  let h = href.split("?")[0].replace(/\/+$/, "");
  const i = h.lastIndexOf("/");
  if (i >= 0) h = h.slice(i + 1);
  try {
    return decodeURIComponent(h);
  } catch {
    return h;
  }
}

function extOf(name = "") {
  const i = name.lastIndexOf(".");
  return i < 0 ? "" : name.slice(i + 1);
}

// fmtTs: settings.svelte.js (local time or UTC per the settings)

// ---- search -----------------------------------------------------------------
// copyparty filesystem search: POST JSON {q, n} with ?srch to any volume path.
// Response: { hits: [{rp, sz, ts, tags?}], trunc }. Needs the server-side
// file index (-e2dsa); a 500 usually means indexing is disabled.
// at: vpath to POST to. The server checks permissions on the REQUESTED path,
// so anonymous visitors must post to a folder they can read — "/" would 403.
//
// The query grammar only accepts `key op value` triples; a bare word is
// parsed as a TAG KEY, which yields a broken match-everything query. So
// plain words become `name like "*word*"` — input that already uses the
// grammar (contains an operator) is passed through untouched.
export function buildQuery(q) {
  if (/[=<>]|(^|\s)like(\s|$)/.test(q)) return q;
  return q
    .split(/\s+/)
    .filter(Boolean)
    .map((w) => `name like "*${w.replace(/"/g, '\\"')}*"`)
    .join(" and ");
}

// scope: optional vpath — only return hits below that folder. The indexed
// `path` column is "<volume>/<subdir>" without a leading slash and holds the
// hit's parent directory, hence the == / like pair.
/// One search hit (`{rp, sz, ts, tags}`, `rp` percent-encoded) as a listing entry.
function hitEntry(h) {
  let rp = h.rp || "";
  try {
    rp = rp.split("/").map(decodeURIComponent).join("/");
  } catch {}
  const vpath = "/" + rp.replace(/^\/+/, "");
  const name = vpath.split("/").filter(Boolean).pop() || vpath;
  const isDir = (h.rp || "").endsWith("/");
  const e = extOf(name);
  return {
    name,
    vpath: isDir ? vpath.replace(/\/+$/, "") : vpath,
    isDir,
    sz: h.sz ?? 0,
    ts: h.ts || 0,
    dt: h.ts ? fmtTs(h.ts) : "",
    ext: e,
    tags: h.tags || {},
    kind: isDir ? "dir" : fileKind(name, e),
  };
}

/// `signal` plus a deadline. Returns the chained signal and a cleanup for its timer.
function deadline(signal, ms) {
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(new DOMException("timeout", "TimeoutError")), ms);
  const onAbort = () => ctrl.abort(signal.reason);
  if (signal) {
    if (signal.aborted) ctrl.abort(signal.reason);
    else signal.addEventListener("abort", onAbort, { once: true });
  }
  return {
    signal: ctrl.signal,
    done() {
      clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
    },
  };
}

export async function search(q, n = 500, at = "/", scope = "", signal = undefined) {
  q = buildQuery(q);
  const s = scope.replace(/^\/+|\/+$/g, "").replace(/"/g, '\\"');
  if (s) q = `( path = "${s}" or path like "${s}/*" ) and ( ${q} )`;
  const p = at.endsWith("/") ? at : at + "/";
  const res = await fetch(url(p, "?srch"), {
    method: "POST",
    credentials: "include",
    redirect: "manual",
    signal,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ q, n }),
  });
  if (res.type === "opaqueredirect" || (res.status >= 300 && res.status < 400))
    throw new GatewayAuthError();
  if (res.status === 401 || res.status === 403) throw new AuthError();
  if (res.status === 429) throw new Error("search rate-limited — wait a moment and retry");
  if (!res.ok) {
    const t = (await res.text().catch(() => "")).replace(/<[^>]*>/g, "").trim().slice(0, 200);
    throw new Error(`search failed (HTTP ${res.status}): ${t || "is the file index (-e2dsa) enabled?"}`);
  }
  const data = await res.json();
  const hits = (data.hits || []).map(hitEntry);
  return { hits, trunc: !!data.trunc, partial: !!data.partial };
}

// ---- shares -------------------------------------------------------------------
// Create a share: POST JSON {k, vp, perms, pw, exp} with ?share. vp entries:
// folders end with "/", single files don't. exp is minutes (0 = never).
// The server replies "created share: <url>" — clients take the url at [15:].
export async function createShare(vpaths, { key, perms = ["read"], pw = "", exp = 0 } = {}) {
  const body = {
    k: key,
    vp: vpaths,
    perms,
    pw,
    exp: exp ? String(exp) : "",
  };
  const t = await action("/", "?share", {
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  return t.slice(15).trim();
}

// copyparty's own share-management page (list / delete / extend).
export function sharesUrl() {
  return url("/", "?shares");
}

// ---- control panel ------------------------------------------------------------
// The control panel: account, admin stats, volume list, browse/upload permissions,
// unfinished uploads and active downloads.
export async function controlPanel() {
  // fileparty answers the control panel as JSON (`?h&j`): no page to parse
  const res = await req("/", "?h&j", { headers: { Accept: "application/json" } });
  if (!res.ok) throw new Error(`control panel unavailable (HTTP ${res.status})`);
  const j = await res.json();
  return { ...j, k304: j.k304 ?? null, no304: j.no304 ?? null };
}

// toggle the k304 / no304 client-cache cookies (?cc&setck=k304=y)
export async function setCk(name, on) {
  const res = await fetch(url("/", `?cc&setck=${name}=${on ? "y" : "n"}`), {
    credentials: "include",
    redirect: "manual",
  });
  await drain(res);
}

// server-wide recent uploads (?ru) — everything the current account can see,
// not just our own files like ?ups. JSON variant: ?ru&j
export async function listRecentUploads(filter = "") {
  const q = "?ru&j" + (filter ? "&filter=" + encodeURIComponent(filter) : "");
  const res = await req("/", q, { headers: { Accept: "application/json" } });
  if (!res.ok) {
    const t = (await res.text().catch(() => "")).replace(/<[^>]*>/g, "").trim().slice(0, 200);
    throw new Error(`could not list recent uploads (HTTP ${res.status}): ${t}`);
  }
  const data = await res.json();
  return (data.ups || []).map((u) => {
    const clean = u.vp.split("?")[0];
    let vpath = clean;
    try {
      vpath = clean.split("/").map(decodeURIComponent).join("/");
    } catch {}
    return {
      vp: u.vp,
      vpath,
      name: vpath.split("/").filter(Boolean).pop() || vpath,
      sz: u.sz ?? 0,
      at: u.at || 0,
      un: u.un || "",
      ip: u.ip || "",
    };
  });
}

// The caller's shares (all of them for share admins): ?shares answers JSON
// {now, shares: [{k, url, src, files, perms, pw, owner, created, expires, expired}]}.
// Mapped to the shape the control panel uses.
export async function listShares() {
  const res = await req("/", "?shares");
  if (!res.ok) {
    const t = (await res.text().catch(() => "")).trim().slice(0, 200);
    throw new Error(`could not list shares (HTTP ${res.status}): ${t}`);
  }
  const { now, shares } = await res.json();
  return (shares || []).map((s) => {
    const files = s.files || null;
    const src = (s.src || "/").replace(/\/+$/, "");
    const one = files && files.length === 1 ? files[0] : "";
    return {
      k: s.k,
      href: "/" + shrPrefix() + "/" + s.k + "/" + (one ? encodeURIComponent(one) : ""),
      url: s.url,
      pw: !!s.pw,
      vp: files ? src + "/" + (one || files.join(", ")) : src + "/",
      perms: s.perms,
      nf: files ? String(files.length) : "0",
      un: s.owner,
      created: s.created || 0,
      expires: s.expires || 0,
      minLeft: s.expires == null ? "inf" : s.expired ? "dead" : String((s.expires - now) / 60),
    };
  });
}

// act: "rm" to delete, or a number of minutes to add to the expiry
// (negative shortens; a share that never expires stays so).
export async function editShare(k, act) {
  const res = await fetch(url("/", `?eshare=${act}&skey=${encodeURIComponent(k)}`), {
    method: "POST",
    credentials: "include",
    headers: { Accept: "application/json" },
  });
  if (!res.ok) {
    const t = (await res.text().catch(() => "")).trim().slice(0, 200);
    throw new Error(`share edit failed (HTTP ${res.status}): ${t}`);
  }
  await drain(res);
}

// IdP cache (admin only): scrape ?idp; forget a user via ?idp=rm=<user>
export async function listIdp() {
  // fileparty keeps no IdP user cache: `?idp&j` is a list (empty there)
  const res = await req("/", "?idp&j", { headers: { Accept: "application/json" } });
  if (!res.ok) {
    const t = (await res.text().catch(() => "")).trim().slice(0, 200);
    throw new Error(`could not list idp cache (HTTP ${res.status}): ${t}`);
  }
  const rows = await res.json().catch(() => []);
  return Array.isArray(rows) ? rows : [];
}

export async function idpForget(un) {
  const res = await fetch(url("/", "?idp=rm=" + encodeURIComponent(un)), {
    credentials: "include",
    redirect: "manual",
  });
  if (!res.ok && res.type !== "opaqueredirect" && !(res.status >= 300 && res.status < 400)) {
    throw new Error(`forget failed (HTTP ${res.status})`);
  }
  await drain(res);
}

// always consume or cancel response bodies — an unread body keeps the
// connection open, which shows up as a stuck transfer in the control panel.
async function drain(res) {
  try {
    if (res.body) await res.body.cancel();
  } catch {}
}

export async function rescanVol(vp) {
  const res = await req(vp, "?scan");
  if (!res.ok) throw new Error(`rescan failed (HTTP ${res.status})`);
  await drain(res);
}

// Share the data of identical files on every volume (admin; fp-db dedupe.rs). Starts a
// background run: rescan, then kernel-verified sharing; progress shows in the control panel.
export async function dedupeAll() {
  const res = await req("/", "?dedupe");
  if (!res.ok) throw new Error(`could not start sharing duplicates (HTTP ${res.status})`);
  await drain(res);
}

export async function reloadCfg() {
  const res = await req("/", "?reload=cfg");
  if (!res.ok) throw new Error(`reload failed (HTTP ${res.status})`);
  return (await res.text()).replace(/<[^>]*>/g, "").trim().slice(0, 200);
}

export function stackUrl() {
  return url("/", "?stack");
}

// ends the copyparty session on every browser
// ---- change password (`act=chpw`, the control panel's "change password") ----
// The reply is plain text: "new password OK", or the reason it was refused ("password is
// taken", "too short", …).
export async function changePassword(pw) {
  const fd = new FormData();
  fd.append("act", "chpw");
  fd.append("pw", pw);
  const res = await fetch(url("/", ""), { method: "POST", credentials: "include", body: fd });
  // fileparty answers in plain text ("new password OK", or the reason it was refused)
  const said = (await res.text()).trim();
  if (!/new password OK/i.test(said))
    throw new Error(said || `password change failed (HTTP ${res.status})`);
}

export async function logoutEverywhere() {
  const fd = new FormData();
  fd.append("act", "logout");
  const res = await fetch(url("/", ""), { method: "POST", credentials: "include", body: fd });
  if (!res.ok && res.status !== 302) throw new Error(`logout failed (HTTP ${res.status})`);
  await drain(res);
}

// ---- unpost (delete your own recent uploads) ---------------------------------
// GET ?ups lists the caller's recent uploads: { f: [{vp, sz, at}], nu, nc, noc }.
// vp is percent-encoded and may carry a ?k= filekey which must be preserved
// when deleting. noc=1 means unpost is disabled server-side.
export async function listUps(filter = "", base = "/") {
  const q = "?ups" + (filter ? "&filter=" + encodeURIComponent(filter) : "");
  const res = await req(base, q, { headers: { Accept: "application/json" } });
  if (!res.ok) {
    const t = (await res.text().catch(() => "")).replace(/<[^>]*>/g, "").trim().slice(0, 200);
    throw new Error(`could not list recent uploads (HTTP ${res.status}): ${t}`);
  }
  const data = await res.json();
  const ups = (data.f || []).map((u) => {
    const clean = u.vp.split("?")[0];
    let vpath = clean;
    try {
      vpath = clean.split("/").map(decodeURIComponent).join("/");
    } catch {}
    return {
      // the delete endpoint wants decoded paths (no %xx, no ?k= suffix);
      // the raw u.vp from the server is url-encoded and would never match
      vp: vpath,
      vpath,
      name: vpath.split("/").filter(Boolean).pop() || vpath,
      sz: u.sz ?? 0,
      at: u.at || 0,
      dt: u.at ? fmtTs(u.at) : "",
    };
  });
  return { ups, disabled: !!data.noc };
}

// Delete recent uploads; vps are the exact `vp` strings from listUps.
export async function unpost(vps, base = "/", keepalive = false) {
  return action(base, "?delete&unpost&lim=" + vps.length, {
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(vps),
    keepalive,
  });
}

// ---- mutations --------------------------------------------------------------
async function action(vpath, query, opts = {}) {
  const res = await fetch(url(vpath, query), {
    method: "POST",
    credentials: "include",
    redirect: "manual",
    ...opts,
  });
  if (res.type === "opaqueredirect" || (res.status >= 300 && res.status < 400))
    throw new GatewayAuthError();
  if (res.status === 401 || res.status === 403) {
    const t = await res.text().catch(() => "");
    throw new AuthError(t.trim() || "not allowed");
  }
  if (!res.ok) {
    const t = await res.text().catch(() => "");
    throw new Error(`HTTP ${res.status}: ${t.trim().slice(0, 300)}`);
  }
  // read the body so the connection is released immediately
  return await res.text().catch(() => "");
}

// Create a folder named `name` inside folder `parent`.
export async function mkdir(parent, name) {
  const fd = new FormData();
  fd.append("act", "mkdir");
  fd.append("name", name);
  return action(parent, "", { body: fd });
}

// Move/rename: dst is the full destination vpath (including the new filename).
export async function move(src, dst) {
  return action(src, "?move=" + encodeURIComponent(dst));
}

// Rename within the same folder.
export async function rename(vpath, newName) {
  const dst = joinVpath(parentVpath(vpath), newName);
  return move(vpath, dst);
}

export async function copy(src, dst) {
  return action(src, "?copy=" + encodeURIComponent(dst));
}

// Delete a file/folder (recursive for folders).
export async function remove(vpath) {
  return action(vpath, "?delete");
}

// ---- upload --------------------------------------------------------------
// Primary backend is up2k (copyparty's chunked/hashed/resumable protocol,
// same one its own UI uses): hash the file in chunks (sha512, first 33 bytes,
// urlsafe-b64), handshake with the chunk list, POST only the chunks the
// server asks for (deduped + resumable), re-handshake until confirmed.
// Falls back to plain multipart bput if up2k fails for non-auth reasons.

function up2kChunksize(size) {
  let cs = 1024 * 1024;
  let step = 512 * 1024;
  for (;;) {
    for (const mul of [1, 2]) {
      const n = Math.ceil(size / cs);
      if (n <= 256 || (cs >= 32 * 1024 * 1024 && n <= 4096)) return cs;
      cs += step;
      step *= mul;
    }
  }
}

async function up2kHash(blob) {
  const d = await crypto.subtle.digest("SHA-512", await blob.arrayBuffer());
  const b = new Uint8Array(d, 0, 33);
  let s = "";
  for (const c of b) s += String.fromCharCode(c);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_");
}

// Outcome of a single chunk POST. The protocol has three distinct outcomes and
// two of them are NOT failures, so they are modelled explicitly rather than as
// "threw vs didn't throw" — treating BUSY as an error is exactly what turns one
// transient blip into a failed upload (the server 400s harder on every resend).
//   ACCEPTED — chunks written.
//   BUSY     — "already got that" / "already being written to": the server
//              already has these chunks, or another connection is writing them.
//              upstream up2k.js drops them and lets the next handshake confirm.
//   RETRY    — transient (network drop, timeout, 5xx); safe to resend.
// Anything genuinely fatal (auth, cancel) is thrown instead.
const POST = Object.freeze({ ACCEPTED: "accepted", BUSY: "busy", RETRY: "retry" });

// POST one HTTP request carrying a (possibly stitched) byte range of the
// file. `cids` is the list of chunk hashes covered (first one stays full
// length, the rest are truncated and packed into the header — same wire
// format the original up2k.js uses). `subc` is the byte offset *within the
// covered range* when this POST is a sub-piece of a single oversized chunk
// (X-Up2k-Subc); 0 for normal stitched batches.
function postBatch(purl, wark, cids, body, subc, onbytes, signal) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    // Detach the abort listener once this POST settles. `once:true` only fires
    // on abort, so without this every chunk POST leaves a listener attached to
    // the upload's single AbortSignal — thousands of them for a large file,
    // held for the whole upload.
    let drop = () => {};
    if (signal) {
      const onAbort = () => xhr.abort();
      signal.addEventListener("abort", onAbort, { once: true });
      drop = () => signal.removeEventListener("abort", onAbort);
      xhr.onabort = () => {
        onbytes?.(-xhr.upload?.loaded || 0);
        drop();
        reject(new DOMException("upload cancelled", "AbortError"));
      };
    }
    xhr.open("POST", purl);
    xhr.withCredentials = true;
    // Same timeout policy as upstream up2k.js: a flat budget to begin with,
    // then extended on every progress event so a slow-but-alive transfer is
    // never killed, while a silently stalled proxy is. Without this a request
    // that never completes hangs the whole queue forever.
    const t0 = Date.now();
    xhr.timeout = 42000;
    // header packing: first cid full, remaining cids truncated. plen scales
    // down as the batch grows so the whole header stays under ~192 chars.
    let header = cids[0];
    if (cids.length > 1) {
      let plen = Math.floor(192 / cids.length);
      plen = plen > 9 ? 9 : plen < 2 ? 2 : plen;
      header += "," + plen + "," + cids.slice(1).map((c) => c.slice(0, plen)).join("");
    }
    xhr.setRequestHeader("X-Up2k-Hash", header);
    xhr.setRequestHeader("X-Up2k-Wark", wark);
    if (subc) xhr.setRequestHeader("X-Up2k-Subc", String(subc));
    xhr.setRequestHeader("Content-Type", "application/octet-stream");
    let sent = 0;
    xhr.upload.onprogress = (e) => {
      onbytes?.(e.loaded - sent);
      sent = e.loaded;
      xhr.timeout = 64000 + (Date.now() - t0);
    };
    xhr.onload = () => {
      drop();
      if (xhr.status < 300) return resolve(POST.ACCEPTED);

      onbytes?.(-sent); // roll back progress; the piece was not accepted
      const txt = String(xhr.responseText || "").replace(/<[^>]*>/g, "").trim();
      // Auth problems are never fixed by resending, so surface them as fatal.
      if (xhr.status === 401 || xhr.status === 403)
        return reject(new AuthError(`not allowed (HTTP ${xhr.status}) — are you logged in?`));
      // up2k.py raises these as 400 when the chunk is already present or is
      // being written by a sibling connection. Both mean "stop sending this".
      if (txt.indexOf("already got that") + 1 || txt.indexOf("already being written") + 1)
        return resolve(POST.BUSY);
      // 5xx and the stitch/protocol 400s are worth one more try, but only
      // after the caller re-handshakes to learn what is actually still needed.
      resolve(POST.RETRY);
    };
    xhr.onerror = xhr.ontimeout = () => {
      drop();
      onbytes?.(-sent);
      resolve(POST.RETRY);
    };
    xhr.send(body);
  });
}

/// The file's up2k chunk hashes (`cids`, in order) and one blob per distinct hash (`byCid`, for
/// sending). `onprogress(done, total, "hash")` as the bytes are read.
async function up2kHashes(file, onprogress, signal) {
  const size = file.size;
  const csz = up2kChunksize(size);
  const cids = [];
  const byCid = new Map();
  let hashed = 0;
  for (let ofs = 0; ofs < size; ofs += csz) {
    if (signal?.aborted) throw new DOMException("upload cancelled", "AbortError");
    const blob = file.slice(ofs, Math.min(ofs + csz, size));
    const cid = await up2kHash(blob);
    cids.push(cid);
    if (!byCid.has(cid)) byCid.set(cid, blob);
    hashed += blob.size;
    onprogress?.(hashed, size, "hash");
  }
  if (!size) onprogress?.(1, 1, "hash");
  return { cids, byCid };
}

/// Files on the server with the same content as the local `file` (upstream's "search" drop
/// zone): its chunk hashes go in an up2k handshake marked `srch`, which the server answers with
/// the matching files of every volume this user can read, instead of starting an upload. Needs
/// the server's file index. Resolves to entries like `search()`'s hits.
export async function findCopies(at, file, onprogress, signal) {
  const { cids } = await up2kHashes(file, onprogress, signal);
  const dir = at.endsWith("/") ? at : at + "/";
  const res = await fetch(url(dir, ""), {
    method: "POST",
    credentials: "include",
    redirect: "manual",
    signal,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      name: file.name,
      size: file.size,
      lmod: Math.floor((file.lastModified || Date.now()) / 1000),
      hash: cids,
      srch: 1,
    }),
  });
  if (res.type === "opaqueredirect" || (res.status >= 300 && res.status < 400)) throw new GatewayAuthError();
  if (res.status === 401 || res.status === 403) throw new AuthError();
  if (!res.ok) {
    const t = (await res.text().catch(() => "")).replace(/<[^>]*>/g, "").trim().slice(0, 200);
    throw new Error(`finding copies failed (HTTP ${res.status}): ${t || "is the file index enabled?"}`);
  }
  const data = await res.json();
  return (data.hits || []).map(hitEntry);
}

// onprogress(done, total, phase) — phase is "hash" while checksumming locally,
// "up" while bytes are on the wire, "dedup" when the server already had the
// whole file and nothing needed uploading.
async function up2kUpload(vpath, file, onprogress, signal, opts = {}) {
  const size = file.size;
  const dir = vpath.endsWith("/") ? vpath : vpath + "/";

  const csz = up2kChunksize(size); // the chunk size, for slicing the POSTs below
  const { cids, byCid } = await up2kHashes(file, onprogress, signal);

  const hs = {
    hash: cids,
    name: file.name,
    size,
    lmod: Math.floor((file.lastModified || Date.now()) / 1000),
  };
  // an existing file of the same name: `opts.replace` is "no" (the default: the upload gets a
  // new name), "newer" (replace if the upload is newer), "always" (or `true`), or "skip"
  const rep = { newer: "mt", always: true, true: true, skip: "skip" }[String(opts.replace)];
  if (rep !== undefined) hs.replace = rep;
  // a volume with a lifetime: how long to keep this upload (seconds; 0 = the volume's)
  if (opts.life > 0) hs.life = opts.life;

  // Cross-round state. `nojoin` mirrors upstream up2k.js: after any chunk POST
  // goes wrong it holds the number of chunks that were still outstanding, and
  // stitching stays disabled until we have got 6 chunks past that point. Big
  // stitched POSTs are the first thing to fail on a memory-limited or
  // body-buffering reverse proxy, so shrinking them is the recovery path.
  let nojoin = 0;
  // Bail only when rounds stop making progress, rather than after a fixed
  // count — a slow link legitimately needs many rounds, and a stuck server
  // shows up as "need" not shrinking.
  let prevNeed = -1;
  let stale = 0;
  // Handshake backoff state (upstream's t.coolmul / t.cooldown).
  let coolmul = 0;
  let hsRetry = 0;

  // The handshake is a tiny POST; without a deadline a half-open connection leaves the upload
  // queue waiting forever (the chunk POSTs already have a watchdog). Each attempt gets its own.
  const hsPost = async () => {
    const d = deadline(signal, 20_000);
    try {
      return await fetch(url(dir, ""), {
        method: "POST",
        credentials: "include",
        redirect: "manual",
        signal: d.signal,
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(hs),
      });
    } catch (e) {
      if (e?.name === "TimeoutError") {
        throw new HandshakeStalledError(
          "the server did not answer the upload handshake within 20 s; it may still be " +
            "processing this file, so try again in a while"
        );
      }
      throw e;
    } finally {
      d.done();
    }
  };

  for (let round = 0; ; round++) {
    let res;
    try {
      res = await hsPost();
    } catch (e) {
      if (e.name === "AbortError" || signal?.aborted || e instanceof HandshakeStalledError) throw e;
      // transient network blip; one retry after a short pause
      await new Promise((ok) => setTimeout(ok, 1500));
      if (signal?.aborted) throw new DOMException("upload cancelled", "AbortError");
      res = await hsPost();
    }
    if (res.type === "opaqueredirect" || (res.status >= 300 && res.status < 400))
      throw new GatewayAuthError();
    if (res.status === 401 || res.status === 403)
      throw new AuthError(`not allowed (HTTP ${res.status}) — are you logged in?`);
    if (!res.ok) {
      const txt = (await res.text()).replace(/<[^>]*>/g, "").trim().slice(0, 400);
      const says = (s) => txt.indexOf(s) + 1;

      // Permanent rejections — upstream marks these failed and never retries.
      if (says("upload blocked by x") ||
          says("upload rejected, file already exists") ||
          says("upload rejected, a file with that name already exists"))
        throw new RefusedError(`upload refused: ${txt.slice(0, 200)}`);
      // "not now" answers (rate limit, a partial still settling, a busy source) are retried
      // below; any other 400/404/409/413/507 is the server's final word on this file (a bad
      // name, too big for the volume, the disk is full, the folder is gone). Upstream's client
      // retries these forever with a toast; waiting minutes for the same refusal helps no one.
      const later = says("rate-limit") || says("partial upload exists at a different") ||
        says("source file busy");
      if (!later && [400, 404, 409, 413, 507].includes(res.status))
        throw new RefusedError(`upload refused (HTTP ${res.status}): ${txt.slice(0, 200)}`);

      // Everything else means "not now": an explicit rate-limit penalty, a
      // partial upload of the same file still settling, or a busy source file.
      // Upstream waits and re-handshakes rather than failing the upload — this
      // is a large part of why its uploads look more reliable than ours did.
      let waitMs;
      const rl = txt.match(/rate-limit ([0-9.]+)/);
      if (rl) {
        waitMs = parseFloat(rl[1]) * 1000;
      } else {
        // Ask the server to re-examine an existing partial next time round.
        if (says("partial upload exists at a different") || says("source file busy"))
          hs.want_recheck = true;
        // upstream's chill(): exponential backoff, capped at 32s.
        coolmul = Math.min((coolmul || 0.5) * 2, 32);
        waitMs = coolmul * 1000;
      }
      if (++hsRetry > 12)
        throw new Error(`up2k handshake failed (HTTP ${res.status}): ${txt.slice(0, 200)}`);
      await new Promise((ok) => setTimeout(ok, waitMs));
      if (signal?.aborted) throw new DOMException("upload cancelled", "AbortError");
      continue;
    }
    hsRetry = 0;
    coolmul = 0;
    const r = await res.json();
    const need = r.hash || [];
    if (!need.length) {
      // round 0 with nothing to send = the server already had this file
      onprogress?.(size || 1, size || 1, round ? "up" : "dedup");
      return;
    }
    // Absolute ceiling. The no-progress check below catches a stuck server, but
    // `need` can also oscillate without ever reaching 0 (e.g. another client
    // uploading the same file concurrently), which would spin forever.
    if (round > 64)
      throw new Error(`up2k: gave up after ${round} handshakes (${need.length} chunk(s) still missing)`);
    if (need.length === prevNeed) {
      if (++stale >= 6)
        throw new Error(`up2k: server still missing ${need.length} chunk(s) after repeated retries`);
    } else {
      stale = 0;
    }
    prevNeed = need.length;

    // Set when a POST fails in a way that makes the rest of this round's queue
    // untrustworthy; drains the workers so we re-handshake instead of guessing.
    let hiccup = false;
    let upDone = 0;
    const upTotal = need.reduce((a, cid) => a + (byCid.get(cid)?.size || 0), 0) || 1;
    // Bytes the server already has (dedup hits, plus anything landed in an
    // earlier round). Reporting cumulative file progress instead of per-round
    // progress keeps the bar monotonic across re-handshakes — otherwise a new
    // round restarts at 0 while `phase` stays "up", so the UI's phase-change
    // reset never fires and speed/ETA go haywire.
    const baseDone = Math.max(0, size - upTotal);
    const tick = (n) => {
      upDone = Math.max(0, Math.min(upDone + n, upTotal));
      onprogress?.(baseDone + upDone, size || 1, "up");
    };

    // the server sends the folder raw (as upstream): a name with # ? or % must be encoded
    const purl =
      API_BASE + r.purl.split("/").map(encodeURIComponent).join("/") + (PW && !shareRoot(r.purl) ? "?pw=" + encodeURIComponent(PW) : "");
    const maxBytes = (opts.postMiB > 0 ? Math.min(opts.postMiB, _u2sz.max) : _u2sz.max) * 1024 * 1024;

    // Stitch size, same shape as upstream up2k.js. Rather than always batching
    // up to the server's target, scale it by how much data is left *per
    // connection*: with little left to send, big batches would just leave
    // connections idle at the end, and they are also the first thing to fall
    // over on a reverse proxy. Grows ~geometrically, then clamps to the
    // server's preferred size (cfg.u2sz "tgt").
    const parHint = r.sprs ? 3 : 1;
    const bpc = need.reduce((a, cid) => a + (byCid.get(cid)?.size || 0), 0) / parHint;
    let ocs = 1024 * 1024, stp = 512 * 1024, ccs = ocs;
    while (ccs < bpc) {
      ocs = ccs;
      ccs += stp; if (ccs < bpc) ocs = ccs;
      ccs += stp; stp *= 2;
    }
    // the settings' request size (opts.postMiB, 0 = the server's) can only shrink it
    const tgtMiB = opts.postMiB > 0 ? Math.min(opts.postMiB, _u2sz.tgt) : _u2sz.tgt;
    const stitchMiB = Math.max(1, Math.min(Math.floor(ocs / 1024 / 1024), tgtMiB));
    const stitchBytes = stitchMiB * 1024 * 1024;

    // Map each missing cid back to its file-offset chunk index, then group
    // consecutive indices into batches whose total byte-length stays under
    // the stitch target. A batch becomes one HTTP POST (with possibly many
    // chunk-hashes stuffed into the X-Up2k-Hash header).
    // NOTE: FIRST occurrence, not last. A file can contain the same chunk more
    // than once (zero padding, VM images, sparse data) and the server expands a
    // stitched X-Up2k-Hash header against a de-duplicated chunk list built from
    // first occurrences, then gap-checks the batch against those offsets
    // (up2k.py handle_chunks). Recording the last index makes the server reject
    // the batch with "only sibling chunks can be stitched".
    const idxByCid = new Map();
    for (let i = 0; i < cids.length; i++) if (!idxByCid.has(cids[i])) idxByCid.set(cids[i], i);
    const missingIdx = need.map((c) => idxByCid.get(c)).filter((i) => i !== undefined).sort((a, b) => a - b);

    // jobs[]: each job is { idxs: number[], car, cdr } describing one POST.
    // Chunk sizes are uniform (csz) except possibly the very last chunk.
    const jobs = [];
    let i = 0;
    while (i < missingIdx.length) {
      const start = missingIdx[i];
      let end = start;
      let nbytes = Math.min(csz, size - start * csz);
      // Recently burned? Send this chunk on its own. `missingIdx.length - i` is
      // how many chunks are still outstanding, so this stays unstitched until
      // 6 chunks have landed since the failure, then stitching resumes.
      const solo = nojoin && nojoin - (missingIdx.length - i) < 6;
      // extend the batch while indices stay consecutive AND total bytes
      // would still fit under the stitch target (or maxBytes for safety)
      let nparts = 1;
      while (!solo && i + 1 < missingIdx.length && missingIdx[i + 1] === end + 1) {
        const nextSize = Math.min(csz, size - (end + 1) * csz);
        if (nbytes + nextSize > Math.min(stitchBytes, maxBytes)) break;
        // upstream also caps the part COUNT at the stitch size in MiB, which
        // keeps the X-Up2k-Hash header short when chunks are small.
        if (++nparts > stitchMiB) break;
        nbytes += nextSize;
        end = missingIdx[++i];
      }
      const car = start * csz;
      const cdr = Math.min(size, (end + 1) * csz);
      const batchCids = [];
      for (let k = start; k <= end; k++) batchCids.push(cids[k]);
      jobs.push({ idxs: [start, end], cids: batchCids, car, cdr });
      i++;
    }

    const queue = jobs.slice();
    const par = r.sprs ? Math.min(3, queue.length) : 1;
    const worker = async () => {
      for (;;) {
        // A sibling worker hit trouble: stop feeding the server and let the
        // loop re-handshake to find out what is genuinely still missing.
        // Resending a batch blind is what escalates one blip into a failure.
        if (hiccup) return;
        const job = queue.shift();
        if (!job) return;
        const body = file.slice(job.car, job.cdr);
        // returns the final outcome so the sub-chunk walk can stop on BUSY
        const sendOnce = async (b, subc) => {
          for (let attempt = 0; ; attempt++) {
            const outcome = await postBatch(purl, r.wark, job.cids, b, subc, tick, signal);
            if (outcome === POST.ACCEPTED) return outcome;
            if (outcome === POST.BUSY) {
              // Server already has these chunks (or is writing them). Not an
              // error — but stitching is now suspect, so back off to single
              // chunks for a while, exactly as upstream's `nojoin` does.
              nojoin = missingIdx.length;
              return outcome;
            }
            nojoin = missingIdx.length;
            if (attempt >= 1) { hiccup = true; return outcome; }
            await new Promise((ok) => setTimeout(ok, 1000 * (attempt + 1)));
            if (signal?.aborted) throw new DOMException("upload cancelled", "AbortError");
          }
        };
        if (body.size <= maxBytes) {
          await sendOnce(body, 0);
        } else {
          // a single chunk (csz) is larger than the proxy's per-request cap;
          // upstream's protocol breaks it into ≤maxBytes pieces using the
          // X-Up2k-Subc header which carries the offset within the batch
          let off = 0;
          while (off < body.size) {
            const end = Math.min(body.size, off + maxBytes);
            // The server tracks a resume offset per chunk, so carrying on after
            // it said BUSY (already got it / being written) desyncs that state.
            if ((await sendOnce(body.slice(off, end), off)) !== POST.ACCEPTED) break;
            off = end;
          }
        }
      }
    };
    await Promise.all(Array.from({ length: par }, worker));
  }
}

export async function uploadFile(vpath, file, onprogress, signal, opts = {}) {
  if (window.crypto?.subtle) {
    try {
      return await up2kUpload(vpath, file, onprogress, signal, opts);
    } catch (e) {
      // auth and user-cancel won't be fixed by changing protocol
      if (e instanceof AuthError || e instanceof GatewayAuthError || e instanceof RefusedError ||
          e instanceof HandshakeStalledError || e.name === "AbortError") throw e;
      console.warn("up2k failed, falling back to bput:", e);
      // Tell the caller, so the UI can show that this file took the slow,
      // non-resumable path. Silently degrading hides real up2k breakage: an
      // upload "succeeds" while the chunked protocol is completely broken.
      // The reason rides along in the phase string to avoid changing the
      // onprogress signature; consumers match the "fallback:" prefix.
      onprogress?.(0, 1, "fallback:" + (e?.message || String(e)).slice(0, 120));
    }
  }
  return bputUpload(vpath, file, onprogress, signal, opts);
}

// Fallback: plain multipart bput. XHR for upload progress events.
function bputUpload(vpath, file, onprogress, signal, opts = {}) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    if (signal) {
      signal.addEventListener("abort", () => xhr.abort(), { once: true });
      xhr.onabort = () => reject(new DOMException("upload cancelled", "AbortError"));
    }
    xhr.open("POST", url(vpath, "?want=json" + (opts.replace === true || opts.replace === "always" ? "&replace" : "") +
      (opts.life > 0 ? "&life=" + opts.life : "")));
    xhr.withCredentials = true;
    xhr.upload.onprogress = (e) => {
      if (e.lengthComputable) onprogress?.(e.loaded, e.total, "up");
    };
    xhr.onload = () => {
      if (xhr.status >= 200 && xhr.status < 300) resolve();
      else if (xhr.status === 401 || xhr.status === 403)
        reject(new AuthError(`not allowed (HTTP ${xhr.status}) — are you logged in?`));
      else
        reject(new Error(`HTTP ${xhr.status}: ${String(xhr.responseText || "").replace(/<[^>]*>/g, "").trim().slice(0, 200)}`));
    };
    xhr.onerror = () => reject(new Error("network error during upload"));
    const fd = new FormData();
    fd.append("act", "bput");
    fd.append("f", file, file.name);
    xhr.send(fd);
  });
}

// Download a selection of entries (names relative to `vpath`) as one archive.
// copyparty: multipart POST to the folder with ?zip / ?tar, fields act=zip +
// files=<newline-separated names>. Submitted as a real form so the browser
// handles the download stream.
export function downloadSelection(vpath, names, fmt = "zip") {
  const form = document.createElement("form");
  form.method = "POST";
  form.enctype = "multipart/form-data";
  form.action = url(vpath, "?" + archiveQuery(fmt));
  form.style.display = "none";
  const add = (name, value) => {
    const i = document.createElement("input");
    i.type = "hidden";
    i.name = name;
    i.value = value;
    form.appendChild(i);
  };
  add("act", "zip");
  add("files", names.join("\n"));
  document.body.appendChild(form);
  form.submit();
  setTimeout(() => form.remove(), 10000);
}

// ---- text editing (copyparty `tput`) ----------------------------------------
// Fetch a text file's current contents.
/// A text file's current content, never from the browser's cache: the editor compares it with
/// what it opened before saving (Editor.svelte), and a cached copy would hide another edit.
/// A text file with what a save has to keep: `bom`, the mark at its start; `encoding`, other than
/// "utf-8" for an old file (Windows-1252, as browsers read them) or one of Windows' UTF-16;
/// `binary`, not a text at all.
export async function readText(vpath, { signal } = {}) {
  const res = await req(vpath, "", { signal, cache: "no-store" });
  if (!res.ok) throw new Error(`could not load file: HTTP ${res.status}`);
  const b = new Uint8Array(await res.arrayBuffer());
  const utf16 = b[0] === 0xff && b[1] === 0xfe ? "utf-16le" : b[0] === 0xfe && b[1] === 0xff ? "utf-16be" : "";
  if (utf16) return { text: new TextDecoder(utf16).decode(b), bom: false, encoding: utf16, binary: false };
  const bom = b[0] === 0xef && b[1] === 0xbb && b[2] === 0xbf, binary = b.includes(0);
  try {
    return { text: new TextDecoder("utf-8", { fatal: true }).decode(b), bom, encoding: "utf-8", binary };
  } catch {
    return { text: new TextDecoder("windows-1252").decode(b), bom: false, encoding: "windows-1252", binary };
  }
}

// Overwrite a text/markdown file. Sends lastmod=-1 to skip the server's own optimistic-lock
// check, which needs the file's mtime in ms (the listing only has seconds); the editor does
// the check itself instead: before saving it re-reads the file and compares it with what it
// opened (a conflict is asked about, never overwritten silently).
// Note: without delete-permission copyparty only allows editing extensions in
// its `rw_edit` set (default: md).
export async function saveText(vpath, text) {
  const fd = new FormData();
  fd.append("act", "tput");
  fd.append("lastmod", "-1");
  // a Blob, not a string: the browser sends a text field's line breaks as CRLF (every save
  // turned a file's "\n" into "\r\n"); a file part goes byte for byte. Must be last.
  fd.append("body", new Blob([text], { type: "text/plain" }), "body");
  const t = await action(vpath, "", { body: fd });
  let j = { ok: true };
  try {
    j = JSON.parse(t);
  } catch {}
  if (j.ok === false) throw new Error("save rejected (file changed on server)");
  return j;
}

/// Whether something exists at `vpath` (a HEAD request; false when unreachable).
export async function exists(vpath) {
  try {
    const r = await fetch(url(vpath), { method: "HEAD", credentials: "include", redirect: "manual" });
    return r.ok;
  } catch {
    return false;
  }
}

// ---- in-zip browsing (comics: .cbz) -----------------------------------------
// List entries inside a zip/cbz: returns [{ fn }]. zget pulls one inner file.
export async function zls(vpath) {
  const res = await req(vpath, "?zls", { headers: { Accept: "application/json" } });
  if (!res.ok) throw new Error(`zls failed: HTTP ${res.status}`);
  return res.json();
}
export function zgetUrl(vpath, inner) {
  return url(vpath, "?zget=" + encodeURIComponent(inner));
}

// ---- auth -------------------------------------------------------------------
// The password is remembered (sessionStorage) and appended as ?pw= to every
// request — no cookies needed, so it works cross-origin. Same-origin we also
// hit /?pw= once so copyparty sets its cookie (harmless either way).
// at: where the password is for — a share's root for a share password
// (it unlocks only that share), "/" for an account.
export async function login(pw, at = "/") {
  setPw(pw);
  const p = at.endsWith("/") ? at : at + "/";
  const res = await fetch(url(p, at === "/" ? "" : "?ls"), { credentials: "include" });
  // a wrong password is a 401; the caller re-tries the listing to find out
  // whether the right one also grants access here.
  await drain(res);
  if (!res.ok) setPw("");
  return res.ok;
}

/// Unlock a password share: the password goes ONCE, in the `x-fp-pw` header (never in a URL), and
/// the server answers with the share's own unlock cookie (`fp_s_<key>`, HttpOnly, Path=the
/// share), which the browser then sends with every request inside that share — fetches,
/// <img>, <video> with Range, downloads, new tabs, reloads. Nothing is kept in JS.
/// Returns { ok: true } or { ok: false, message } with a message for the prompt.
export async function unlockShare(root, pw) {
  const p = root.endsWith("/") ? root : root + "/";
  let res;
  try {
    res = await fetch(url(p, "?ls"), {
      credentials: "include",
      redirect: "manual",
      // percent-encoded: a header cannot carry just any character, and a URL would keep it
      headers: { Accept: "application/json", "x-fp-pw": encodeURIComponent(pw) },
    });
  } catch (e) {
    return { ok: false, message: `could not reach the server (${e.message})` };
  }
  await drain(res);
  if (res.ok) return { ok: true };
  if (res.status === 429) {
    const s = Number(res.headers.get("Retry-After")) || 60;
    const wait = s >= 120 ? `${Math.ceil(s / 60)} min` : `${s} s`;
    return { ok: false, message: `too many attempts, try again in ${wait}` };
  }
  if (res.status === 401) return { ok: false, message: "wrong password" };
  if (res.status === 404) return { ok: false, message: "this share link is not valid: it expired or was removed" };
  if (res.status === 403) return { ok: false, message: "too many wrong passwords: this address is blocked for a while" };
  return { ok: false, message: `the server answered HTTP ${res.status}` };
}

// Full-page link to the server (triggers any auth gateway like Authelia,
// then shows copyparty's control panel where you can also log in).
export function serverLoginUrl() {
  return (API_BASE || "") + "/?h";
}

// ---- account sign-in -------------------------
// How this server signs people in, and how this client is signed in: `?h&j`'s `auth`
// {via, accounts, idp, persistent} plus `acct`. null when the server is too old to say or
// unreachable (callers then assume accounts and no IdP, the pre-existing behaviour).
export async function authInfo() {
  // inside a share the visitor is anonymous by design (the server ignores accounts there), and
  // a share page asks for nothing outside the share prefix
  if (shareRoot(decodeURIComponent(location.pathname))) return null;
  try {
    const res = await fetch(url("/", "?h&j"), { credentials: "include", headers: { Accept: "application/json" } });
    if (!res.ok) return null;
    const j = await res.json();
    return j.auth ? { ...j.auth, acct: j.acct || "" } : null;
  } catch {
    return null;
  }
}

// Sign in with an account: POST act=login (username optional: upstream's password-only
// accounts). Same-origin the server answers with a session cookie (HttpOnly; it survives
// reloads, new tabs and server restarts) and nothing is kept here. Cross-origin a cookie
// would be third-party and blocked, so the old ?pw= scheme stays there: the credential is
// kept for this tab (sessionStorage) and appended to every URL.
// Resolves {ok, acct?, reason?, msg?, retryAfter?}; reason is "wrong-password", "banned"
// (retryAfter = seconds), "no-password" or "unreachable". Never throws.
export async function signIn({ user = "", password }) {
  const fd = new FormData();
  fd.append("act", "login");
  if (user) fd.append("uname", user);
  fd.append("cppwd", password);
  let res;
  try {
    res = await fetch(url("/", ""), {
      method: "POST",
      credentials: "include",
      headers: { Accept: "application/json" },
      body: fd,
    });
  } catch {
    return { ok: false, reason: "unreachable" };
  }
  let j = {};
  try { j = await res.json(); } catch { /* a proxy's HTML error page */ }
  if (res.ok && j.ok) {
    if (CROSS_ORIGIN) setPw(user ? `${user}:${password}` : password);
    return { ok: true, acct: j.acct || user };
  }
  if (j.reason) return { ok: false, reason: j.reason, msg: j.msg || j.error, retryAfter: j.retryAfter };
  const ra = parseInt(res.headers.get("retry-after") || "", 10);
  if (ra > 0) return { ok: false, reason: "banned", retryAfter: ra };
  if (res.status === 401) return { ok: false, reason: "wrong-password" };
  if (res.status >= 500 || res.status === 0) return { ok: false, reason: "unreachable" };
  return { ok: false, reason: "error", msg: j.msg || j.error || `sign-in failed (HTTP ${res.status})` };
}

// Log out on this device: the server ends this browser's session (act=logout scope=device)
// and clears its cookie; any remembered share/cross-origin password is forgotten too.
export async function logout() {
  setPw("");
  const fd = new FormData();
  fd.append("act", "logout");
  fd.append("scope", "device");
  await fetch(url("/", ""), { method: "POST", credentials: "include", headers: { Accept: "application/json" }, body: fd })
    .then(drain)
    .catch(() => {});
}

// ---- path helpers -----------------------------------------------------------
export function joinVpath(base, name) {
  const b = base.replace(/\/+$/, "");
  return (b === "" ? "" : b) + "/" + name;
}

export function parentVpath(vpath) {
  const p = vpath.replace(/\/+$/, "");
  const i = p.lastIndexOf("/");
  return i <= 0 ? "/" : p.slice(0, i);
}

export function crumbs(vpath) {
  // inside a share, the share itself is the root — the user can't go above it
  const sr = shareRoot(vpath);
  const parts = (sr ? vpath.slice(sr.length) : vpath).split("/").filter(Boolean);
  // the vpath is already decoded (route.js / hashroute.js): decoding again broke a folder named
  // "100%" (a URIError: the page went blank) and showed "a%20b" as "a b"
  const out = [{ name: sr ? sr.split("/").pop() : "Home", vpath: sr || "/" }];
  let acc = sr || "";
  for (const part of parts) {
    acc += "/" + part;
    out.push({ name: part, vpath: acc });
  }
  return out;
}

// ---- presentation helpers ---------------------------------------------------
// what the server can make a preview of (crates/fp-thumb/src/spec.rs `kind_of`) except "ts" (here
// that is TypeScript more often than a recording) and bare h264/h265 streams (they get none)
const IMG = new Set(["jpg", "jpeg", "jfif", "jpe", "png", "apng", "ico", "qoi", "jp2", "j2k", "jpx", "pbm", "pgm", "ppm", "pnm", "pam", "hdr", "gif", "webp", "avif", "bmp", "svg", "jxl", "heic", "heif", "tif", "tiff",
  // camera RAW (the server thumbnails them with rawler; upstream's th-r-raw list)
  "3fr", "arw", "cr2", "cr3", "crw", "dcr", "dng", "erf", "k25", "kdc", "mdc", "mef", "mos", "mrw", "nef", "nrw", "orf", "pef",
  "raf", "raw", "rw2", "sr2", "srf", "srw", "x3f", "iiq"]); // heic/heif/tif(f)/RAW: most browsers cannot decode them; the lightbox then shows the server's preview
const VID = new Set(["mp4", "webm", "mkv", "mov", "m4v", "avi", "ogv", "wmv", "flv", "mpg", "mpeg", "m2ts", "mts", "3gp", "vob"]);
const AUD = new Set(["mp3", "flac", "ogg", "oga", "opus", "m4a", "m4b", "wav", "aac", "wma", "ape", "wv", "alac", "aif", "aiff", "mka", "weba", "ac3", "dts", "tta", "amr", "au"]);
const TXT = new Set(["txt", "md", "log", "json", "yaml", "yml", "toml", "ini", "csv", "xml", "sh", "py", "js", "ts", "css", "html", "c", "h", "cpp", "rs", "go", "java"]);
const PDF = new Set(["pdf"]);
const COMIC = new Set(["cbz"]); // .cbr is RAR; copyparty can't open it (zip only)

function ext(name, hint) {
  if (hint) return hint.toLowerCase();
  const i = name.lastIndexOf(".");
  return i < 0 ? "" : name.slice(i + 1).toLowerCase();
}

export function fileKind(name, hint) {
  const e = ext(name, hint);
  if (IMG.has(e)) return "image";
  if (VID.has(e)) return "video";
  if (AUD.has(e)) return "audio";
  if (PDF.has(e)) return "pdf";
  if (COMIC.has(e)) return "comic";
  if (TXT.has(e)) return "text";
  if (OFFICE.has(e)) return "office";
  return "file";
}

// Office documents open in the server's WOPI editor (copyparty --wopi →
// Euro-Office). From its discovery: first line edits in place, second converts
// to the modern format beside the original. Text/csv/md/html/pdf keep their
// in-app readers.
const OFFICE = new Set(
  ("docx docm dotx dotm odt ott rtf xlsx xlsm xlsb xltx xltm ods ots pptx pptm ppsx ppsm potx potm odp otp " +
    "doc dot fodt xls xlt fods ppt pps pot fodp odg wps wpt et ett dps dpt stw sxw sxc sxi hwp hwpx pages numbers key").split(" "),
);
// copyparty's launch page for one file: <folder>/?wopi=<name>
export function officeUrl(vpath) {
  const i = vpath.lastIndexOf("/");
  return url(vpath.slice(0, i + 1), "?wopi=" + encodeURIComponent(vpath.slice(i + 1)));
}

// Kinds copyparty can usually produce a thumbnail for via ?th.
// office: the preview embedded in the file (office_thumb.py); none -> placeholder -> icon
// audio: the embedded cover art, so an album folder shows its covers as upstream's grid does;
// a song without one gets the placeholder, which Thumb turns back into the note icon
const THUMBABLE = new Set(["image", "video", "comic", "pdf", "office", "audio"]);
export function hasThumb(entry) {
  return THUMBABLE.has(entry.kind);
}

// Kinds we can preview in-app (lightbox / comic reader).
const PREVIEWABLE = new Set(["image", "video", "audio", "pdf", "text", "comic"]);
export function canPreview(entry) {
  return PREVIEWABLE.has(entry.kind);
}

// Sniff whether an unknown file is text: grab the first few KB and look for
// binary bytes. Trusts a text-ish content-type, otherwise counts control chars.
export async function sniffText(vpath) {
  try {
    const res = await fetch(fileUrl(vpath), {
      credentials: "include",
      headers: { Range: "bytes=0-4095" },
    });
    if (!res.ok) {
      await drain(res);
      return false;
    }
    const ct = res.headers.get("content-type") || "";
    if (/^text\/|json|xml|javascript|yaml|csv/i.test(ct)) {
      await drain(res);
      return true;
    }
    // stream at most 4 KB then cancel, in case the server ignored the Range
    const reader = res.body.getReader();
    const chunks = [];
    let got = 0;
    while (got < 4096) {
      const { done, value } = await reader.read();
      if (done) break;
      chunks.push(value);
      got += value.length;
    }
    try {
      await reader.cancel();
    } catch {}
    const buf = new Uint8Array(got);
    let off = 0;
    for (const c of chunks) {
      buf.set(c.subarray(0, Math.min(c.length, buf.length - off)), off);
      off += c.length;
    }
    if (!buf.length) return true;
    let ctrl = 0;
    for (const b of buf) {
      if (b === 0) return false;
      if (b < 7 || (b > 13 && b < 27)) ctrl++;
    }
    return ctrl / buf.length < 0.05;
  } catch {
    return false;
  }
}

export function humanSize(n) {
  if (n == null || n < 0) return "";
  const u = ["B", "KB", "MB", "GB", "TB", "PB"];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < u.length - 1) {
    v /= 1024;
    i++;
  }
  return (i === 0 ? v : v.toFixed(v < 10 ? 1 : 0)) + " " + u[i];
}

// A folder's summary from the index (`e2ds`): its recursive size and how many files are below
// it (`tags[".files"]`, every file at any depth, not the direct children). "" without an index.
export function folderCount(e) {
  const n = e.tags?.[".files"];
  return n == null ? "" : `${Number(n).toLocaleString()} file${n === 1 ? "" : "s"}`;
}
const KINDS = {
  image: "Picture", video: "Video", audio: "Audio", pdf: "PDF", comic: "Comic",
};
const KIND_EXT = {
  Document: "doc docx odt rtf pages epub", Spreadsheet: "xls xlsx ods csv tsv", Slides: "ppt pptx odp key",
  Archive: "zip 7z rar tar gz tgz bz2 xz zst", "Disk image": "iso img dmg", Text: "txt md log nfo",
  Code: "sh py js ts css html c h cpp rs go java json yaml yml toml ini xml",
};
const EXT_KIND = new Map(Object.entries(KIND_EXT).flatMap(([k, v]) => v.split(" ").map((x) => [x, k])));
/// What a file is, in a word, for the list ("PDF", "Spreadsheet"); an unknown one by its
/// extension ("BLEND file").
export function kindName(e) {
  if (e.isDir) return "Folder";
  const ext = (e.ext || "").toLowerCase();
  return EXT_KIND.get(ext) || KINDS[e.kind] || (ext && ext.length < 8 ? `${ext.toUpperCase()} file` : "File");
}

export function folderSummary(e) {
  const count = folderCount(e);
  return count && e.sz > 0 ? `${humanSize(e.sz)} · ${count}` : count;
}

// Text-like files we offer an in-app editor for.
export function isEditable(entry) {
  return !entry.isDir && entry.kind === "text";
}

export const can = {
  read: (perms) => perms.includes("read"),
  write: (perms) => perms.includes("write"),
  get: (perms) => perms.includes("get"),
  delete: (perms) => perms.includes("delete"),
  move: (perms) => perms.includes("move"),
};

/// The five entities the server's `html_escape` produces, back to text.
function unescapeHtml(s) {
  const map = { "&lt;": "<", "&gt;": ">", "&quot;": '"', "&#39;": "'", "&#x27;": "'", "&amp;": "&" };
  return s.replace(/&(lt|gt|quot|amp|#39|#x27);/g, (m) => map[m]);
}

// ---- API tokens (fileparty; docs/TOKENS.md) ---------------------------------------------
// A token acts as the signed-in user who made it, narrowed to its permissions and folders, for
// scripts and apps (`Authorization: Bearer fpt_…`). Stock copyparty has none: listTokens then
// answers null and the control panel hides the tab.

async function tokenErr(res, what) {
  const t = (await res.text().catch(() => "")).trim().slice(0, 200);
  return new Error(`${what} (HTTP ${res.status})${t ? ": " + t : ""}`);
}

/// `{ tokens: [{id, owner, name, perms, paths, created, expires, last_used}], admin }`, or null
/// when this server has no tokens. `all`: everyone's (admins).
export async function listTokens(all = false) {
  const res = await req("/.cpr/tokens", all ? "?all" : "", { headers: { Accept: "application/json" } });
  if (res.status === 404 || res.status === 405) return null;
  if (!res.ok) throw await tokenErr(res, "could not list tokens");
  const j = await res.json().catch(() => null);
  return j && Array.isArray(j.tokens) ? j : null;
}

/// Makes a token: `{name, perms: "r"|"rw"|…, paths: ["/music"], days: 30|null}`. Returns
/// `{ token, info }`; `token` (the secret text) is shown once and never again.
export async function createToken({ name, perms, paths = [], days = null }) {
  const res = await req("/.cpr/tokens", "", {
    method: "POST",
    headers: { "Content-Type": "application/json", Accept: "application/json" },
    body: JSON.stringify({ name, perms, paths, days }),
  });
  if (!res.ok) throw await tokenErr(res, "could not create the token");
  return res.json();
}

export async function revokeToken(id) {
  const res = await req("/.cpr/tokens/" + encodeURIComponent(id), "", { method: "DELETE" });
  if (!res.ok && res.status !== 404) throw await tokenErr(res, "could not revoke the token");
}

// ---- downloads by the server (fileparty; docs/DOWNLOADS.md) -------------------------------

async function fetchErr(res, what) {
  const t = await res.text().catch(() => "");
  let said = t.trim();
  try {
    said = JSON.parse(t).error || said;
  } catch {}
  return new Error(said.slice(0, 400) || `${what} (HTTP ${res.status})`);
}

async function fetchPost(path, body, what) {
  const res = await req("/.cpr/fetch" + path, "", {
    method: "POST",
    headers: { "Content-Type": "application/json", Accept: "application/json" },
    body: JSON.stringify(body),
  });
  if (!res.ok) throw await fetchErr(res, what);
  return res.status === 204 ? null : res.json();
}

/// `{ rows, qbittorrent: null | {ok, error, folders}, dir, aria2, curl, admin }`, or null when
/// the server has no downloads or this account may not use them.
export async function listDownloads() {
  const res = await req("/.cpr/fetch", "", { headers: { Accept: "application/json" }, wait: 10000 });
  if ([401, 403, 404, 405].includes(res.status)) return null;
  if (!res.ok) throw await fetchErr(res, "could not list the downloads");
  const j = await res.json().catch(() => null);
  return j && Array.isArray(j.rows) ? j : null;
}

/// What a pasted text would download: `[{kind, title, from, engine, error}]`.
export async function checkDownload(text) {
  return (await fetchPost("/check", { text }, "could not read this")).found;
}

/// Starts it: `{text, dir, name?, torrent?, options?}` (`torrent`: a .torrent file, base64;
/// `options`: how a torrent starts). Returns
/// `{ added, errors }`.
export function addDownload(d) {
  return fetchPost("", d, "could not start the download");
}

/// `action`: pause, resume, remove; a torrent has more (docs/DOWNLOADS.md), some with a `value`.
/// `id` "qbittorrent": its own limits.
export function downloadAction(id, action, value) {
  return fetchPost("/" + encodeURIComponent(id), { action, value }, "could not do this");
}

/// A torrent looked at closely: `{ properties, files, trackers, peers }`.
export async function downloadDetails(id) {
  const res = await req("/.cpr/fetch/" + encodeURIComponent(id), "", { headers: { Accept: "application/json" } });
  if (!res.ok) throw await fetchErr(res, "could not read this torrent");
  return res.json();
}

// Routing: the folder shown is the page's own path, as in the stock UI. The server answers a
// browser opening /music/ with this app, so /music/ IS the address of that folder: deep links,
// bookmarks, reload and back/forward are plain URLs. Moving between folders uses the History API
// (no reload); links marked `data-nav` are intercepted for that.

/** A vpath ("/music/a b/") as a URL path, each segment percent-encoded ("#", "?", "%" too). */
export function pathUrl(vpath) {
  return vpath
    .split("/")
    .map((s) => encodeURIComponent(s))
    .join("/");
}

/** The vpath of the current page. Old hash links (`/ui/#/music/`) are moved to their path. */
export function currentPath() {
  const h = location.hash;
  if (h.startsWith("#/")) {
    // Decode per segment and never throw: an old bookmark with a raw `%` (a folder named
    // "100%") used to raise URIError here, during boot, and the app came up blank.
    const p = h
      .slice(1)
      .split("?")[0]
      .split("/")
      .map((s) => {
        try {
          return decodeURIComponent(s);
        } catch {
          return s;
        }
      })
      .join("/");
    history.replaceState(null, "", pathUrl(p) + location.search);
    return p;
  }
  try {
    return decodeURIComponent(location.pathname) || "/";
  } catch {
    return location.pathname || "/";
  }
}

import { dropLayers, whenSettled } from "./layers.js";

const listeners = new Set();

/** Called with the new vpath on every navigation (ours and the browser's back/forward). */
export function onNavigate(fn) {
  listeners.add(fn);
  const pop = () => fn(currentPath());
  window.addEventListener("popstate", pop);
  return () => {
    listeners.delete(fn);
    window.removeEventListener("popstate", pop);
  };
}

/** Go to `vpath` without a reload; `replace` keeps it out of the history. An open viewer's
 *  history entry (layers.js) is replaced rather than left behind. */
export function go(vpath, { replace = false } = {}) {
  whenSettled(() => {
    const url = pathUrl(vpath);
    if (dropLayers() || replace) history.replaceState(null, "", url);
    else history.pushState(null, "", url);
    for (const fn of listeners) fn(vpath);
  });
}

/** Absolute link to a folder, for copying and sharing. */
export function folderLink(vpath) {
  return location.origin + pathUrl(vpath);
}

// in-app links (`<a data-nav href=...>`): a plain click navigates without a reload; a middle
// click, ctrl/cmd-click or "open in new tab" still gets the real URL
document.addEventListener("click", (e) => {
  const a = e.target.closest?.("a[data-nav]");
  if (!a || e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey)
    return;
  const url = new URL(a.href, location.href);
  if (url.origin !== location.origin) return;
  e.preventDefault();
  go(decodeURIComponent(url.pathname));
});

// The ui/ app's address: the folder (or file) shown lives in the URL's hash, `#/music/a b/`,
// because this app is served beside upstream copyparty (e.g. from a `/ui/` volume) and cannot
// own the page path the way web/ does (web/src/lib/route.js).
//
// Each path segment is percent-encoded (encodeURIComponent), so names with `?`, `#`, `&` or `%`
// survive: before session 006 the vpath went into the hash raw and came back through decodeURI,
// so a folder "Why?" opened "Why" (the rest read as a query string), a link to "a#b.mp4" lost
// its tail, and a folder "100%" threw a URIError that stopped the app from starting.
// Old raw links still work: a segment that is not valid percent-encoding is taken as written.

/** `#` + `vpath` with each segment encoded. */
export function hashOf(vpath) {
  return "#" + vpath.split("/").map((s) => encodeURIComponent(s)).join("/");
}

/** A full link to `vpath` in this app (for copying and sharing). */
export function appLink(vpath) {
  return location.origin + location.pathname + location.search + hashOf(vpath);
}

function decodeSeg(s) {
  try {
    return decodeURIComponent(s);
  } catch {
    return s; // "100%" in an old, unencoded link
  }
}

/** The hash split into the vpath (decoded) and its `?query` (still encoded, without the `?`). */
export function parseHash(hash) {
  const raw = hash.replace(/^#/, "");
  // an encoded name holds `%3F`, never `?`: the first literal `?` starts the query
  const qi = raw.indexOf("?");
  const path = qi >= 0 ? raw.slice(0, qi) : raw;
  return { vpath: path.split("/").map(decodeSeg).join("/"), query: qi >= 0 ? raw.slice(qi + 1) : "" };
}

// Helpers shared by the media players (Lightbox, VideoPlayer).

// action: on unmount, drop the element's src so the browser actually stops downloading.
// Without it, switching files or closing the viewer left the previous fetch streaming until
// the socket idled out (big videos especially).
export function killOnDestroy(node) {
  return {
    destroy() {
      try { node.pause?.(); } catch {}
      try {
        node.removeAttribute("src");
        // <video>/<audio> release the connection only after load() on the empty src;
        // an <iframe> needs the attribute gone (and about:blank to be sure)
        if (node.tagName === "IFRAME") node.src = "about:blank";
        else node.load?.();
      } catch {}
    },
  };
}

/// "1:02:03" / "4:05"
export function clock(s) {
  if (!Number.isFinite(s) || s < 0) s = 0;
  s = Math.floor(s);
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), x = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${x}` : `${m}:${x}`;
}

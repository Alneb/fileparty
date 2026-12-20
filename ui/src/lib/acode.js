// Playing audio the browser cannot decode (wma, ape, wv, alac, flac on old Safari, …): the
// server transcodes it on request (`?th=opus|owa|mp3`, crates/fp-thumb/src/acode.rs) and
// serves the result with byte ranges, so seeking works. Same idea as the stock UI's `acode`.
//
// Which is tried first is the user's choice too (the settings' "music" part, `conv` below).
//
// Decided twice: up front, from canPlayType on the extension's type (an empty answer means
// "no"), and again when the <audio> element reports an error for the original.

const TYPES = {
  mp3: "audio/mpeg",
  m4a: "audio/mp4",
  m4b: "audio/mp4",
  aac: "audio/aac",
  flac: "audio/flac",
  wav: "audio/wav",
  ogg: "audio/ogg",
  oga: "audio/ogg",
  opus: 'audio/ogg; codecs="opus"',
  weba: "audio/webm",
  webm: "audio/webm",
  mka: "audio/x-matroska",
  wma: "audio/x-ms-wma",
  ape: "audio/ape",
  wv: "audio/wavpack",
  alac: "audio/mp4",
  aif: "audio/aiff",
  aiff: "audio/aiff",
};

function can(type) {
  try {
    return !!document.createElement("audio").canPlayType(type);
  } catch {
    return false;
  }
}

/// The transcode this browser plays best: opus in Ogg, else opus in WebM (Safari 18+), else mp3.
export function transcodeTarget() {
  if (can('audio/ogg; codecs="opus"')) return "opus";
  if (can('audio/webm; codecs="opus"')) return "owa";
  return "mp3";
}

/// Whether the original is worth trying (a type the browser knows it may play).
export function playsNatively(ext) {
  const t = TYPES[String(ext || "").toLowerCase()];
  return !!t && can(t);
}

/// `url` with `th=<fmt>` added.
export function transcodeUrl(url, fmt) {
  return url + (url.includes("?") ? "&" : "?") + "th=" + fmt;
}

/// The transcode targets the user can pick (upstream's mt_c2*): opus in Ogg (most browsers),
/// opus in WebM (Safari 17.5+), opus in CAF (older iPhones), mp3 (anything), and lossless flac
/// or wav (a server allows those only when told to; a refusal falls back to the original).
export const TARGETS = ["opus", "owa", "caf", "mp3", "flac", "wav"];
const TARGET_TYPES = {
  opus: 'audio/ogg; codecs="opus"',
  owa: 'audio/webm; codecs="opus"',
  caf: 'audio/x-caf; codecs="opus"',
  mp3: "audio/mpeg",
  flac: "audio/flac",
  wav: "audio/wav",
};
/// Whether this browser says it may play a target (for the settings' warning).
export function canPlayTarget(t) {
  return can(TARGET_TYPES[t] || "");
}

const LOSSLESS = new Set(["flac", "wav"]);
const AAC = new Set(["aac", "m4a", "m4b", "m4r"]);
const OGG = new Set(["ogg", "oga", "opus"]);

/// The URLs to try, in order, to play `entry` as sound (the next one after a playback error).
/// `conv` is the user's choice (settings.svelte.js `audioConv`): `to` the target ("auto" =
/// transcodeTarget), `flac` / `aac` whether those play converted (upstream's ac_flac /
/// ac_aac, to save bandwidth) even when the browser could play the original.
/// An audio file: the transcode first when the user asked for it, or when this browser cannot
/// play the type (then the transcode only); otherwise the original, then the transcode. A
/// video played as audio: the transcode first (the audio track only, a fraction of the
/// bytes), then the original. Shared by the Lightbox and the player bar (player.svelte.js).
export function audioSources(entry, fileUrl, conv = {}) {
  const url = fileUrl(entry.vpath);
  const to = TARGETS.includes(conv.to) ? conv.to : transcodeTarget();
  const th = transcodeUrl(url, to);
  if (entry.kind === "video") return [th, url];
  const ext = String(entry.ext || "").toLowerCase();
  const asked =
    (conv.flac && LOSSLESS.has(ext)) ||
    (conv.aac && AAC.has(ext)) ||
    (to === "mp3" && OGG.has(ext)); // mp3 chosen: this device is taken not to do Ogg (upstream)
  if (!playsNatively(ext)) return [th];
  return asked ? [th, url] : [url, th];
}

// Sidecar subtitles for a video: "Movie.srt", "Movie.es.srt", "Movie.forced.vtt" next to
// "Movie.mkv". SRT is converted to WebVTT here; the bytes are decoded as UTF-8, or as
// Windows-1252 when they are not valid UTF-8 (most Spanish/European .srt files).
// Embedded (MKV) subtitle streams need the server (ffmpeg) and are not read here.

const SUB_EXT = /\.(srt|vtt)$/i;

const stem = (name) => name.replace(/\.[^.]+$/, "");

/// The sidecar subtitle entries for `video` among its folder's `entries`, each with a label
/// and, when the middle part looks like a language code, a srclang.
export function findSubtitles(video, entries) {
  const vs = stem(video.name).toLowerCase();
  const subs = entries.filter((e) => !e.isDir && SUB_EXT.test(e.name));
  // the only video in the folder: any subtitle file there is its own, whatever its name
  const videos = entries.filter((e) => !e.isDir && e.kind === "video");
  const mine = subs.filter((e) => {
    const s = stem(e.name).toLowerCase();
    return s === vs || s.startsWith(vs + ".") || videos.length === 1;
  });
  return mine.map((e) => {
    const s = stem(e.name);
    const mid = s.toLowerCase().startsWith(vs + ".") ? s.slice(vs.length + 1) : "";
    const lang = /^[a-z]{2,3}(-[a-z]{2})?$/i.test(mid.split(".")[0]) ? mid.split(".")[0].toLowerCase() : "";
    const ext = e.name.split(".").pop().toUpperCase();
    // the middle part when it is more than the language ("en.forced", "Director commentary")
    const extra = mid && mid.toLowerCase() !== lang ? mid.replace(/^[a-z]{2,3}(-[a-z]{2})?\./i, "") : "";
    const named = s.toLowerCase() === vs || mid ? "" : s;   // another name altogether
    const label = [langName(lang), extra, named, `${ext} file`].filter(Boolean).join(" · ");
    return { entry: e, label: langName(lang) || extra || named ? label : `subtitles · ${ext} file`, lang };
  });
}

export function decodeText(buf) {
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(buf);
  } catch {
    return new TextDecoder("windows-1252").decode(buf);
  }
}

/// SRT (or VTT) text → WebVTT text.
export function toVtt(text) {
  const t = text.replace(/^﻿/, "").replace(/\r\n?/g, "\n");
  if (/^WEBVTT/.test(t)) return t;
  return "WEBVTT\n\n" + t
    // 00:01:02,345 → 00:01:02.345
    .replace(/(\d{1,2}:\d{2}:\d{2}),(\d{3})/g, "$1.$2")
    // ASS-style override tags some SRTs carry ({\an8}, {\i1})
    .replace(/\{\\[^}]*\}/g, "");
}

/// A cue's text for display: markup (<i>, <b>, <font>) dropped, line breaks kept.
export function cueText(cue) {
  return String(cue.text || "").replace(/<[^>]*>/g, "");
}

/// "eng" / "en" / "pt-BR" → "English" / "Brazilian Portuguese"; "" for none or "und".
export function langName(code) {
  if (!code || code === "und") return "";
  try {
    const n = new Intl.DisplayNames(["en"], { type: "language" }).of(code);
    return n && n !== code && n !== "root" ? n : code;
  } catch {
    return code;
  }
}

const CODECS = { subrip: "SRT", srt: "SRT", ass: "ASS", ssa: "SSA", webvtt: "WebVTT", mov_text: "MP4 text", text: "text" };

/// A subtitle stream inside the video (`?th=subs` entry): language, its title when it says
/// more than that, forced, the format and the track — "English · SDH · SRT · track 3".
export function streamLabel(t) {
  const lang = langName(t.lang);
  const title = (t.title || "").trim();
  const sayTitle = title && !/^(sub(title)?s?|untitled)$/i.test(title) && title.toLowerCase() !== lang.toLowerCase();
  return [
    lang || (sayTitle ? "" : "subtitles"),
    sayTitle ? title : "",
    t.forced && !/forz|forc/i.test(title) ? "forced" : "",
    CODECS[t.codec] || t.codec || "",
    `track ${t.s + 1}`,
  ].filter(Boolean).join(" · ");
}

// ---- the remembered choice ---------------------------------------------------------------------
// Kept in localStorage "fp.subs" as JSON { on, lang, file, label }: matched on what the choice
// MEANS (a language, a sidecar file or a stream), not its exact label, so renaming labels does
// not silently turn subtitles off (it did once: "subtitles" became "subtitles · VTT file").
// Older values were a bare label, or "off".

/// The stored preference, from its raw localStorage value; null when none was ever saved.
export function readPref(raw) {
  if (!raw) return null;
  if (raw === "off") return { on: false };
  try {
    const p = JSON.parse(raw);
    if (p && typeof p === "object" && typeof p.on === "boolean") return p;
  } catch {}
  return { on: true, lang: "", file: null, label: raw };   // a bare label: subtitles were on
}

/// What to remember about a choice (an item of the player's list, or null for "off").
export function prefOf(item) {
  return item ? { on: true, lang: item.lang || "", file: item.sub == null, label: item.label } : { on: false };
}

/// The index in `items` to turn on for `pref`, or -1. Nothing ever saved: a sidecar file if
/// there is one (someone put it next to the video to be read; owner, 2026-12-10), else off —
/// embedded streams wait to be asked for. Otherwise best first: the same label; the same
/// language from the same kind of source; the same language; then, unless other languages are
/// offered, a sidecar file, else the first item. A saved "off" stays off.
export function preferred(items, pref) {
  if (!items.length) return -1;
  if (pref == null) return items.findIndex((x) => x.sub == null);
  if (!pref.on) return -1;
  const at = (f) => items.findIndex(f);
  const tries = [
    (x) => x.label === pref.label,
    (x) => pref.lang && x.lang === pref.lang && (pref.file == null || (x.sub == null) === pref.file),
    (x) => pref.lang && x.lang === pref.lang,
  ];
  for (const t of tries) {
    const i = at(t);
    if (i >= 0) return i;
  }
  // a language was chosen and others are offered, not it: stay off
  if (pref.lang && items.some((x) => x.lang)) return -1;
  const side = at((x) => x.sub == null);
  return side >= 0 ? side : 0;
}

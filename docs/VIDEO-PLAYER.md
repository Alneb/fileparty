# The video player

`web/src/lib/VideoPlayer.svelte`, shown by the lightbox for a video (not in "audio only" mode).
Helpers: `lib/media.js` (killOnDestroy, clock), `lib/subtitles.js`, `lib/resume.js`.
Test: `web/test/video-test.mjs` (fixture and run recipe in its header).

## Why it exists

Until 2026-12-10 the lightbox showed the browser's own `<video controls>`. The owner: "very easy
to lose the focus". The lightbox passed keys to the video only while the `<video>` element had
focus. After any click elsewhere (the title bar, the stage), Space and → went to the lightbox, where
they mean "next file", so pausing a movie opened the next one.

## Design

- **Keys follow the viewer, not the focus.** While a video shows, `Lightbox.onKey` hands every
  key to `VideoPlayer.key(e)` first; it returns true when it used the key. Unused keys (Shift+←/→,
  PageUp/PageDown, Escape outside full screen) stay with the lightbox (previous/next file, close).
- **No `<input type=range>`.** The lightbox ignores keys from inputs, so a focused range slider would
  swallow the arrows again. The seek bar and the volume slider are plain elements with pointer
  events (pointer capture for drags, `touch-action: none`).
- Space on a focused control button is `preventDefault`ed in `key()`, so it plays or pauses once
  instead of also clicking the button.
- **Subtitles are drawn by us.** Tracks get mode `hidden`, and `cuechange` fills an overlay. That way
  they sit above the control bar while it shows (`.vp-cue.lifted`) and look the same in every browser.
- **Full screen is the player box**, not the `<video>`, so controls and subtitles stay visible.
- The double-click that opened the viewer ends on the new picture: clicks in the first 700 ms
  neither pause nor go full screen.

| Key | Action |
| --- | --- |
| Space, K | play / pause |
| ← → | −5 s / +5 s |
| J L | −10 s / +10 s |
| ↑ ↓ | volume ±5 % |
| M | mute |
| F, double-click | full screen |
| C | next subtitle track, then off |
| < > | speed down / up (0.5× … 2×) |
| 0–9 | jump to 0 %, 10 % … 90 % |
| Home End | start / end |
| , . | one frame back / forward (pauses) |
| Shift+← →, PageUp/PageDown | previous / next file |

## Subtitles

Sidecar files only: `Movie.srt`, `Movie.es.srt`, `Movie.forced.vtt` next to `Movie.mkv`. If the
folder holds a single video, any `.srt`/`.vtt` there is used. The middle part names the track, and
is also the `srclang` when it looks like a language code. Bytes are decoded as UTF-8, or as Windows-1252 when
they are not valid UTF-8 (most European `.srt` files). SRT becomes WebVTT in the browser (comma →
dot in timestamps, ASS `{\an8}` tags dropped), and markup is stripped when a cue is drawn. The
choice is remembered in `fp.subs` as JSON `{on, lang, file, label}` and matched by meaning:
the same label, else the same language from the same kind of source (file or stream), else the
same language, else (when no other language is offered) a sidecar file, else the first track.
Not by label alone: renaming labels once turned everyone's subtitles off (live, 2026-12-10:
"subtitles" became "subtitles · VTT file"). Older values (a bare label, or `off`) still read:
a bare label means "on". Sidecars show at once; the server's stream list joins them when it
answers (up to 20 s while the thumbnailer is busy; a 202 offers no streams that time), and a
choice made meanwhile is not overridden.

**With nothing saved yet, a sidecar file starts on** (owner, 2026-12-10): someone put it next to
the video to be read. Embedded streams do not: a video's own tracks are often forced,
commentary or a language nobody asked for, so they wait to be picked. Once the viewer picks
anything, including "off", that choice wins on every later video. Closing the player right
after turning a track on used to log `ERR_FILE_NOT_FOUND`: the `<track>` was still fetching a
blob that teardown had revoked. Revocation now waits 30 s. `web/test/video-test.mjs` checks
the default, that a saved "off" beats it, and that embedded streams stay off. 26/26, and 6
of the new checks fail on the old default.

**Embedded subtitle streams** (MKV) come from the server: `?th=subs` lists the text streams,
and picking one fetches `?th=vtt&sub=N`. While the server is still reading the file it answers
202, and the player shows "loading…" in the menu and asks again after `Retry-After`. Picture
subtitles (PGS) are not offered. See docs/THUMBNAILS.md, "Embedded subtitles". A stream whose name
matches a sidecar's is labelled "· in the file". A remembered choice that names an embedded stream
starts its extraction when the video opens. **Not possible here: audio-track choice.**
`audioTracks` is Safari-only; elsewhere it would need a server remux.

**Labels** (owner, 2026-12-10: a bare "subtitle" said nothing). Built in `lib/subtitles.js`
from what is known, joined with " · ": the language's English name (`Intl.DisplayNames`, which
takes the 3-letter codes MKV uses), the title when it says more than the language (not
"Subtitle"/"Subs"), "forced", the format, and for a stream its track number: "English · SRT file",
"Spanish · Forzados · SRT · track 1", "subtitles · SRT · track 3" when the file says nothing.

## Around the player (owner, 2026-12-10)
- The **video / audio only** switch is in the lightbox's top bar for every video, in both modes
  (it used to sit under the video and on the audio card).
- **Loading**: a card in the middle with a spinner ring in the accent colour and "loading the
  video…", or "buffering…" mid-play; it fades in after 0.35 s so a quick start never flashes.
- The lightbox backdrop is lighter (`rgba(10,12,17,.72)` with an 18 px blur, was `.93` / 6 px): the
  blur keeps the listing from reading as part of the preview.

## Resume

`localStorage["fp.resume"]` maps `{ vpath: { t, d, at } }` and keeps the last 300. Saved every 5 s,
on pause and on unmount. Unmounting empties the src (`killOnDestroy`), which reports time 0, so the
player saves the last position seen while the src was attached. A video resumes when it was left
after 15 s and more than 20 s before the end. A pill offers "start over", and finishing forgets the spot.

## Prior art

- **media-chrome** (Mux, MIT): web-component control bars around a native `<video>`. Its hotkeys
  work only while focus is inside the controller, which is the bug we fixed, and its theming is a
  second system beside the app's CSS variables.
- **Vidstack** (MIT), **Plyr** (MIT): full players with their own layouts and key handling
  (focus-scoped too), 60–100 KB+, and gesture handling that would compete with the lightbox's
  swipe and close gestures.
- **What we took from them:** the YouTube/Plyr key map (K/J/L, `<`/`>`, digits, `,`/`.`), the
  hide-on-idle bar, and the centre feedback note. We built our own because the needs are small, the
  key routing has to live in the lightbox anyway, and the player matches the app's look and icons.


_Updated in session-040 — 2026-12-10: labels, the switch in the top bar, loading card; the remembered choice by meaning._


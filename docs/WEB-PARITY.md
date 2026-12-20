# `web/` against the stock UI: the feature audit (session 006)

The user, session 006: "we need to check the svelte web/ and make sure everything is implemented
there as well", then "yes do the web i think it has many gaps".

**Method.** The list of what the stock UI can do comes from upstream's own UI strings in
`reference/copyparty/copyparty/web/browser.js`: the `ot_` panels, `wt_` buttons, `rc_` context
menu, `ct_`/`cl_` settings, `mt_`/`ml_` player options, `s_` search fields, `fr_` rename, `fz_`
archive formats, `ul_`/`cut_` uploader switches, and `gt_` grid options. Each was checked against
`web/src` (App.svelte, lib/*.svelte, lib/api.js) with targeted greps and by reading the matching
code. "Server" means the backend lacks it too, so the UI alone cannot add it.

## Already in `web/` (no gap)
Folder list and grid views; sorting by name, size and date; the folder tree; breadcrumbs;
multi-select (click, ctrl, shift, rubber band, ctrl-A); keyboard navigation (arrows, Home/End,
PageUp/Down, Enter, Backspace, F2, Delete, `/`, Ctrl+K); cut/copy/paste (shared across tabs);
drag-to-move; rename; delete; undo of rename/move; new folder; new text file; dotfiles toggle;
folder downloads as zip or tar, and the selection as separate files; up2k uploads (hashing,
dedup, resume, chunking, folder drag-drop, folder picker) with a bput fallback; unpost; share
create/edit/list; control panel (recent uploads, active downloads, admin rescan/reload/stack,
IdP sessions, logout everywhere); search (plain words, or upstream's query grammar typed raw);
the Lightbox (images with zoom/rotate/slideshow, video, audio with the server's transcode as a
fallback, text with a line filter, markdown); the editor with preview; the comic reader; office
documents through WOPI; properties; QR codes; m3u playlists saved to the server; folder covers;
folder READMEs and logues; grid zoom; password prompt and share passwords.

## Done (session 006, in both `web/` and `ui/`)
The user's order: "4, the 3, then 2 then 1" (small items, batch rename, tags + search, player),
plus a better PDF preview (pdfium, as in atlas) and bug fixes; everything also goes into `ui/`
("port the things back to the regular ui for normal copyparty").
- **Change password** in the control panel (shown when the server's `?h` page has upstream's
  "change password" link, `a#x`): typed twice, `act=chpw`; success is the reply page saying
  "new password OK" (upstream answers refusals with 200 too). Tested end to end against
  fileparty: the old password then gets 401, the new one 200.
- **Invert selection** and **select all** buttons in the selection bar.
- **Video as audio only** (`gt_vau`): a switch under the video plays the server's audio-only
  transcode (`?th=opus|owa|mp3`, the original as fallback), remembered; "show video" returns.
- **Settings panel** (gear in the toolbar; `lib/settings.svelte.js`, one table of allowed values
  and defaults; `lib/SettingsDialog.svelte`): colours (system/light/dark, `<html data-theme>`),
  local or UTC times, folders first or mixed, natural or plain name sort, thumbnails fill or fit
  (`th=wf`), 3× thumbnails (`th=w3`; upstream's own URL flags), folder READMEs on/off, uploads at
  once (1–6), what to do when the name exists (keep both / replace if newer / replace / skip:
  handshake `replace` = absent / `mt` / `true` / `skip`), and a system notification when uploads
  finish in a background tab.
- Smoke steps: video as audio only, theme switch + persistence, invert (36/36).
- **Video failures are explained**: "loading the video…" until the first frame; when the browser
  cannot decode it (HEVC, AC-3/DTS), the reason plus "play the sound only", "open in a new tab",
  "download". This was one cause of the gray stage the user saw on the reference deployment.
- **Batch rename** (`lib/rename.js` + `lib/BatchRename.svelte`): with several items selected,
  F2, the selection bar's "rename" or the context menu open it. Find-and-replace with a regex and
  `$1` captures, or a pattern from tags (`(title)`, `(tn)`, `(artist)`, …, `(name)`, `(ext)`,
  `(n)`; `[…]` dropped when a tag in it is empty); Windows-safe option; a now → after preview
  with clashes and bad names blocked before anything is sent; each rename goes on the undo list.
  Unit tests `test/rename-test.mjs` (10), smoke "batch rename" (38/38). **Presets** came later in
  the session: named settings kept in the browser, applied from a picker (4 more unit tests).
- **Tag columns** in the list view (`lib/tagcols.js`): one column per key of the folder's
  `taglist` (album, #, artist, title, duration as m:ss, kbps, …), sortable (`tag:<key>`: numbers
  as numbers, missing values last), hidden with the × on hover, back with "+N". Hidden by
  default like upstream's `--mth` (`.vq .aq vc ac fmt res .fps`) plus `.bprs .hz chs`;
  `.files` is never a column. Hidden on narrow screens. Checked against a `--e2ts` server.
- **Search form** (sliders button in the search box; `lib/searchq.js` + `lib/SearchForm.svelte`):
  name / path / tags contain (words, `-not`, `^start`, `end$`, "quoted words"), size from/to in
  MiB, modified and uploaded after/before, and tag values (`.dur>300 artist=x`). The fields become
  one query shown under the form, sent through the same `?srch`. Unit tests
  `test/searchq-test.mjs` (8); each generated form was run against the server's parser. Search by
  file content: see "find copies" below.
- **PDF viewer on PDFium** (the user: "pdfium that we use in atlas in better"): `lib/pdfium-worker.js`
  + `lib/pdfium.js` (ported from atlas `ui/src/lib/pdfium*.ts`, `@embedpdf/pdfium` 2.15.1, MIT)
  and `lib/PdfViewer.svelte`. The file is read in 1 MiB range requests, so a big PDF opens without
  downloading it whole. Pages are laid out at their real proportions, drawn only near the screen at
  the device's pixel density, and redrawn after zoom (−, fit, +, Ctrl ±/0). A page counter, and a
  "browser viewer" button (search, print, forms) that is also the automatic fallback when the
  engine fails. The wasm (4.6 MB) loads only when a PDF opens; the embedded `web/dist` grows by
  that much. Checked in Chromium desktop and Pixel 7 emulation, against fileparty and against
  upstream through `ui/` with an the reference deployment-style share link (`/ui/#/share/<k>/doc.pdf`). Smoke
  "a PDF is drawn by the built-in viewer" (40/40). Later the same session: **find** (highlights,
  next/previous, progressive on long documents), the **outline** as a side list, and a
  **selectable text layer**, and **links** (to a page of the PDF, or to an http(s)/mailto address;
  anything else, `javascript:` included, is dropped).
- Lightbox backdrop made nearly opaque (0.93 + blur): the listing showed through behind
  previews, part of the "gray" look.
- **Music player** (`lib/player.svelte.js` + `lib/PlayerBar.svelte`): a bar fixed at the bottom
  that keeps playing while the user browses, searches or opens the lightbox (a video there
  pauses it). An audio file opens the bar (not the lightbox) with the folder's, or the search's,
  audio tracks in on-screen order. Previous / play / next, a seek bar, shuffle, repeat
  (all → one → off: off stops at the end of the list), volume and mute (desktop), × to stop.
  Clicking the title shows the track's folder; the playing track is marked in list and grid.
  Two `Audio` elements: one plays, the other loads the next track 30 s before the end and takes
  over when it starts (near-gapless). Each tries the original, then the server's transcode
  (`acode.js audioSources`, shared with the lightbox); a track that cannot play is reported and
  skipped. `navigator.mediaSession`: title / artist / album, the embedded cover (`?th=w`), media
  keys, lock-screen controls and position. Keys as upstream: J / P / L, U / O ±10 s. Smoke:
  "the clicked track is the one that plays", "the next track starts by itself", "L and J step",
  "the music goes on in another folder", "× closes the player" (50/50).
  **Stop after this track** (the bar's button, one-shot: the track plays to its end, the player
  stays on it paused, the button clears itself; no next track is preloaded while it is on).
  Smoke "stop after this track stops at its end".
  **Next folder** (a fourth repeat mode, all → next folder → one → off): when the queue ends,
  the next folder with music in the tree's reading order (a folder's own subfolders first, then
  its next sibling, then up; names sorted as people number them, "2" before "10"; folders
  without music passed over; never above a share's root; at most 60 listings per walk).
  `lib/nextfolder.js` (the walk, with the listing injected) + `test/nextfolder-test.mjs` (11);
  smoke "repeat 'next folder': the next album starts when this one ends"; checked in `ui/` on
  upstream too.
  **Sound panel** (session 007; the bar's sliders button, `lib/FxPanel.svelte`): a 10-band
  equalizer (upstream's bands; presets flat / upstream / bass / treble / vocal / loudness;
  automatic headroom plus a level slider; stereo width mono → wide), a **volume leveller**
  (DynamicsCompressor, upstream's defaults −24 dB / knee 30 / 12:1, live gain-reduction meter,
  settings behind a fold), **skip silence** (in the first/last N % of a track, sound under
  −60 dBFS plays 5× faster and muted, as upstream's `mpss`), and **copy track info** (`np:
  Artist – Title (Album) [m:ss/m:ss]`) / **copy as m3u** (a one-track m3u8). Web Audio
  (`lib/afx.svelte.js`) is built only once an effect is switched on, so plain playback is
  untouched; both `<audio>` elements feed one graph. Off when the app is on another address
  than the server (cross-origin media is silent to Web Audio without CORS) — the panel says
  so; on iPhones a note that effects can stop playback with the screen locked. Math in
  `lib/afx.js`, texts in `lib/trackinfo.js`, unit-tested (`test/afx-test.mjs`, 30 checks).
  **Conversion choice** (settings "music converts to": auto / opus / opus-WebM / opus-CAF /
  mp3 / flac / wav; "flac / wav": convert (default, as upstream's `ac_flac`) or the
  original; "aac / m4a": original (default) or convert). The original stays the fallback
  when the server refuses a target. Smoke (web/ on fileparty) 127/127, incl. "the
  leveller turns a loud track down" (proves sound flows through the graph) and "skip silence
  crosses a 3 s silent start"; ui/ checked live on upstream (meter −3.1 dB, gap skipped).
  **Waveform seek bar** (session 007): `?th=p` on a song (docs/THUMBNAILS.md), masked over the
  played / unplayed colours; settings "seek bar": waveform / plain.
- **Bugs found on the way (both apps unless noted):** breadcrumbs decoded the vpath twice, so a
  folder "100%" blanked the page; `ui/` kept raw names in the hash (`Why?` opened `Why`,
  `a#b.mp4` links broke; now `ui/src/lib/hashroute.js`, per-segment encoding, old links still
  open); OfficeFrame's copied link hardcoded `/ui/#`; a link to a file no longer in its folder now
  says so.
- **Phone fixes from an exploratory run (session 006):** the reader's header pushed its close
  button off a phone screen (now wraps); the lightbox's swipe gestures no longer take over a
  drag that scrolls or pans a PDF or long text, nor one on a video's seek bar. The selection bar wraps
  within a phone's width (its ends were off screen, "all"/"invert"/"delete" unreachable).
- **Photos explain themselves** like videos: a spinner while a big photo loads; for a format the
  browser cannot decode (HEIC/HEIF, TIFF, …) the server's large preview (`?th=wf3`) with a note;
  when nothing can show it, "open in a new tab" / "download". Upstream's 200 SVG placeholder for
  an unconvertible file is recognised (only a raster preview counts).
- **Find copies of local files** (upstream's "search" drop zone, `ul_btns` S E A R C H): in the
  search form, "find copies of files…" hashes the chosen files in the browser (never uploads
  them) and sends the up2k handshake with `srch: 1`; the server answers with every file of that
  content in the volumes the user can read. The results view marks each hit "= local name" and
  lists the files with no copy. Needs the server's file index (`--e2ds` / upstream `-e2dsa`).
- **Big folders draw progressively** (in place of upstream's `cdt_lim` pagination, which asks the
  user to click "show more"): the first 300 entries, then 300 more as the end nears. A 5000-photo
  folder's first screen went from 2.6 s to 0.33 s; select all, sort, keyboard and search still
  work on every entry.
- **Paste to upload** (not in upstream): a screenshot or files on the clipboard, pasted into a
  folder, upload there; a generic "image.png" gets a dated name.
- **Open as text** (`rc_txt`): any file up to 16 MiB in the text reader, from the context menu.
- **Photos preload their neighbours** (as upstream's baguetteBox does): the next and previous
  photo load once the current one has, so a swipe shows the next at once; a video shows the
  server's frame as its poster while it loads.
- **The editor never overwrites an edit made elsewhere without asking** (upstream's editor has the
  same guard through `lastmod`): before saving it re-reads the file; when it changed since it was
  opened, it offers to keep editing, save a copy beside it, or replace the other version.

## Gaps

### 1. Music player (largest) — done, see above; the rest below is what remains
Audio plays only inside the Lightbox. Closing it, or navigating away, stops the music. Upstream
has a player bar that persists while you browse. Missing:
- a persistent player bar with play/pause, previous and next, and a seek bar;
- a playlist of the folder's tracks, auto-advance, and at the end of a folder: loop it, go on
  to the next folder, or stop (`ml_pmode`);
- loop one, stop after one, shuffle (`mt_loop`, `mt_one`, `mt_shuf`);
- preloading the next track for near-gapless playback (`mt_preload`);
- OS integration through `navigator.mediaSession`: media keys, lock screen, album cover
  (`mt_octl`, `mt_oscv`);
- hotkeys J / P / L for previous / play / next (`wt_prev`, `wt_play`, `wt_next`);
- ~~a waveform seek bar~~ (done, session 007: `?th=p` on a song, settings "seek bar");
- ~~an equalizer, a dynamic range compressor, skip silence~~ (done, session 007);
- ~~the choice of transcode target and which sources to convert~~ (done; `mt_coth` is
  implicit: formats the browser cannot play are always converted);
- ~~copying track info / m3u on the clipboard~~ (done: the current track; upstream's
  accumulate-a-selection m3u is covered by saved m3u playlists).

### 2. Media tags in the list
The list view shows name, size and modified only. Upstream adds tag columns from the index
(artist, title, album, duration, bitrate, …, from `taglist`) and lets the user hide any column
(`cl_hiddenc`). `?ls` already sends `tags` per file and `taglist`.

### 3. Search form
One text box. Upstream's panel has: size min/max (MiB), modified after/before, uploaded
after/before, path contains, name contains (with `-negation`), tags contains (`^start`,
`end$`), and an "adv." field for specific tag properties (`s_*`). The query grammar is already on
the server (`?srch`), so this is UI only. Also missing: **search by file content**, i.e. drop
files to find copies already on the server (`ul_btns` "S E A R C H", up2k handshake with
`srch`). Needs a check of the server side.

### 4. Batch rename
Single rename only. Upstream (`fr_*`): rename many items at once with a regex and capture
groups, a foobar2000-style pattern from tags (`(title)`, `(artist)`, `(tn)`), windows-safe
names, saved presets, and a preview table of old → new names.

### 5. Selection and context menu
Missing: invert selection (`wt_selinv`, `rc_sin`); "play as audio" for a video (`rc_pla`,
`gt_vau`); "open in textfile viewer" for any file (`rc_txt`).

### 6. Upload switches
Missing: parallel uploads count (`ul_par`); overwrite existing (`cut_umod`, the `replace` flag);
upload lifetime (`u_up_life`; server: the `lifetime` volflag is not ported); alphabetical order
(`cut_az`); OS notification or sound on finish (`cut_nag`, `cut_sfx`); one uploading tab at a
time (`cut_flag`); chunk size (`cut_u2sz`); paste-to-upload (images on the clipboard; upstream
has none, ours would be new). `turbo`/`datechk` are deliberately unsafe and are not proposed.

### 7. Settings
No settings panel. Missing: theme (light/dark override; today the OS decides), language (English
only), UTC times (`ct_utc`), folders first (`ct_dir1st`), natural sort (`ct_nsort`), hi-res
thumbnails (`gt_3x`), crop or fit thumbnails (`gt_crop`), show/hide READMEs (`ct_readme`),
the file-size display (`cl_hfsz`), big-folder pagination (`cdt_lim`), the archive format default
(`cl_ziptype`), and turning off our own right-click menu (`cl_rcm`).
**Done:** the right-click setting ("this app's menu" / "the browser's menu"; `rightClick` in
settings.svelte.js, and `ownMenu(ev)` that every `oncontextmenu` asks first). Shift+right-click
always gives the browser's menu, as upstream. Smoke "right-click: own menu, Shift and the setting
give the browser's". Big-folder pagination is the progressive rendering (progressive.js). The
archive default is not proposed: every place that downloads a folder or a selection offers zip
and tar side by side.

### 8. Needs the server too
- Archive formats: the server has zip, tar and tar.gz. Upstream also offers pax, tar.xz, zip
  with cp437 names, and zip with crc first (`fz_*`; server `fp-archive` `Format`).
- Waveform thumbnails for the seek bar (`?th=p`-style; the spectrogram/waveform thumbnail is in
  the THUMBNAILS gaps list).
- Change password (`chpw`): works in the stock UI's control panel; `web/` has no form for it.
  The server side exists (`act=chpw`), so this is UI only.
- `msg` (send a message to the server log, `?smsg`, `ot_msg`): server deferred.
- Text tail (`?tail`, follow a growing log): server not ported.

## Not proposed
`bup` as a separate panel (`web/` falls back to bput by itself), the right-click "rdb" quirk,
key-notation display, favicon picker, tooltips toggle (ours shows `title`s always), IRC copy
formats beyond plain text.


_Updated in session-007 — 2026-11-22._

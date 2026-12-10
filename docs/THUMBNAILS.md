# Thumbnails (phase 6)

How `?th` works in fileparty, what changed from upstream, and why. Code: `crates/fp-thumb`
(decode, render, cache, sandbox, office) and `crates/fp-http/src/thumb.rs` (the HTTP side).

## The request
- `?th=<fmt>[f][3]`: `j` JPEG, `w` WebP, `p` PNG; `f` = fit inside the box (default: crop to
  fill it, or the volume's `crop`/`th-no-crop`); `3` = 3× the box for high-density screens.
  `x` = JPEG XL (below). A bare `?th` gets JPEG (upstream: 500). `?th=opus|owa|caf|mp3|flac|wav` is the audio transcode (below). `?th=subs` / `?th=vtt&sub=N` are a video's text subtitles (below; not upstream's).
- **No thumbnail → `200` + upstream's placeholder SVG + `X-Thumb: none`.** The tile names the
  extension (`tar.gz`, `unk`, `folder`; upstream's `tx_ico` rules), coloured by it. Until session
  006 this was a bare 404: cleaner for scripts, but upstream's stock grid view uses a plain
  `<img src=?th>` (broken-image boxes) and every miss logged a console error. The header keeps it
  machine-readable; the native UI and atlas already sniff `image/svg+xml` as "show an icon".
  Hue: SHA-256 of the label (upstream SHA-1), so colours differ from upstream but are stable.
- Permissions: a file needs `g` (the same as downloading it); a folder needs `r` (its cover is
  chosen from the listing, and the cover itself is resolved like any path, so a share or `g`-only
  access limits it the same way).
- Replies carry `ETag: "th-<hash>"` and `Cache-Control: private, no-cache`; a matching
  `If-None-Match` gets 304. The ETag changes when the file or the asked shape changes.
- Folder covers: the first `th-covers` name (default `folder.png, folder.jpg, cover.png,
  cover.jpg`, any case, also as a dotfile), else the first picture in the folder by name.

## Decoding: pure Rust in-process, tools in a sandbox
| kind | how | limits |
|---|---|---|
| JPEG, PNG/APNG, GIF, WebP, BMP, TIFF, ICO, QOI, PNM, HDR | `image` crate, in-process; EXIF orientation applied | 200 MP, 65535 px per side, allocation cap |
| JPEG XL | `jxl-oxide`, in-process | 64 MP |
| camera RAW (upstream's `th-r-raw` list + `iiq`) | `rawler`, in-process: the embedded preview if big enough for the box, else the sensor data developed; orientation applied | 200 MP |
| SVG | `resvg`, in-process, **no access to other files** (no external images, fonts from the system only) | 16 MiB source |
| HEIC/HEIF, AVIF, JPEG 2000 | ffmpeg, first frame, sandboxed | see sandbox |
| video | ffmpeg, a frame ⅓ of the way in (ffprobe for the duration) | see sandbox |
| audio | ffmpeg, the embedded cover if any | see sandbox |
| PDF | `pdftoppm`, page 1, sandboxed | see sandbox |
| ODF/OOXML office | the embedded preview (`Thumbnails/thumbnail.png`, `docProps/thumbnail.*`); else Euro-Office renders page 1 (below) | preview ≤ 4 MiB |

Why: the in-process decoders are memory-safe Rust, so a crafted picture cannot run code in the
server; formats only C libraries read (HEVC, AV1, JPEG 2000, PDF) stay out of process. Upstream's
`th-r-*` / `th-dec` decoder lists are accepted and ignored with a warning: the decoder is fixed
per format. `mtag`-style external thumbnail scripts are not run.

### The sandbox (crate `fp-sandbox`, shared with the indexer's ffprobe)
- The child never gets a path: the file, already opened beneath the volume or share root (the VFS
  keeps containment), is its stdin. ffmpeg/ffprobe read it as `-protocol_whitelist fd -i fd:`:
  seekable, and no nested input (a DASH/HLS/concat manifest posing as media) can be opened, not
  even a local file (SECURITY §45). pdftoppm reads `/dev/stdin` (a `/proc` reopen, so seeking
  works). Each run rewinds the input first. The picture comes back on stdout, read with a
  64 MiB cap.
- Always: address-space rlimit 3 GiB, CPU limit, no file writes (`RLIMIT_FSIZE` 0),
  `no_new_privs`, an empty environment, killed after 60 s or when the server dies, the worker's
  nice level.
- With bubblewrap (probed once at startup by running the found tool inside it): also no network,
  no other processes, all namespaces unshared, capabilities dropped, a filesystem of `/usr` (+ the
  loader files) read-only, `/tmp` a tmpfs, no nested user namespaces (`--disable-userns`).
  Inside a container bwrap usually cannot create namespaces; the probe then falls back to
  **Landlock** (reads only beneath `/usr` + the loader, no file writes anywhere, no TCP, no
  signals or ptrace outside the sandbox), and only on a kernel without Landlock to rlimits
  only. The startup log names the layer. Threat model per layer: SECURITY.md §49.

## Rendering (`render.rs`)
- Crop (default) = upstream's `ImageOps.fit` to `min(image, box)`: a small picture is cropped to
  the box's shape at its own size and **never enlarged**. Fit = whole picture inside the box.
- Decoders aim at twice the box (enough for a sharp crop, cheap for the tools); resizing is
  `fast_image_resize` (SIMD). Quality `th-qv` (10–90) for WebP; JPEG gets a little more.

## Work and cache (`lib.rs`)
- A fixed pool of worker threads (`th-mt`; 0 = half the cores, at most 4) at nice 10, which their
  tools inherit: thumbnails never take the CPU from uploads and downloads.
- Concurrent requests for the same thumbnail wait for the one doing the work (upstream's "waiting
  room", without its global mutex). A decoder panic is caught and becomes "none" for every waiter.
- Cache: `<hist>/th/<ab>/<cd>/<sha256>.<ext>`, the hash over the file's **volume** path, mtime,
  size and the shape. So a share and its source volume share one entry, and an edited file gets a
  new entry (and a new ETag) without any invalidation step.
- An empty cache file means "tried, no thumbnail": a damaged file is not re-decoded on every
  listing. Passing trouble (I/O errors, the converter unreachable, a timeout) is not remembered and
  is retried on the next request.
- The cleaner (`th-clean`, default 12 h) deletes entries nobody asked for in `th-maxage` (default
  7 days); a hit refreshes the entry's mtime at most once a day. 0 turns either off.

## Office pages through Euro-Office (`office.rs`)
Replaces copyparty-docker's `office_thumb.py` plugin.
- Enabled when `EO_CONVERTER` and `EO_JWT_SECRET` are set in the environment (the plugin's
  variables; the secret stays out of the config file) and the converter can reach us: `wopi-api`
  from the config, or `EO_CALLBACK`. With a converter but no way back, the startup log warns and
  office pages fall back to the embedded preview only.
- The converter fetches the file from us through a **handout**: one random token,
  `GET /.cpr/th-src/<token>/doc.<ext>`, single use, valid 180 s, revoked as soon as the
  conversion returns. The plugin ran a second HTTP server per file instead.
- The request is signed HS256 (body `token` + `Authorization: Bearer`), like Euro-Office's own
  WOPI flow expects. Redirects are not followed; the JSON reply is capped at 1 MiB.
- The rendered PNG is fetched **only from the converter's own origin**: a reply pointing anywhere
  else is refused (no SSRF through a compromised or misconfigured converter). The result must be
  a PNG ≤ 4 MiB.
- Deploy note (phase 10): `/.cpr/th-src/` must reach the server without Authelia in front, from
  the converter's network only. The token is the only credential.

## Config
| key | scope | default | meaning |
|---|---|---|---|
| `no-thumb` / `dthumb` | global / volume | on | thumbnails off |
| `no-vthumb` / `dvthumb` | global / volume | on | video frames off |
| `dithumb` | volume | on | pictures, PDFs, office off |
| `th-size` / `thsize` | global / volume | `320x256` | the box (each side 16–4096) |
| `th-qv` / `th_qv` | global / volume | 40 | quality 10–90 |
| `th-crop` / `crop` (`y n fy fn`), `th-no-crop` | global / volume | crop | crop or fit by default |
| `th-mt` | global | 0 (auto) | worker threads |
| `th-maxage`, `th-clean` | global | 7 d, 12 h | cache cleaning (seconds; 0 = off) |
| `th-covers` | global | see above | folder cover names |
| `th_spec_p` / `th-spec-p` | volume / global | 1 | song picture: 0 cover, 1 cover else spectrogram, 2 spectrogram |
| `th_spec_fl` / `th-spec-fl` | volume / global | off | spectrogram with a log frequency axis |
| `th-no-jxl` | global | off | no JPEG XL thumbnails |
| `th_pregen` / `th-pregen` | volume / global | none | shapes made for every file at startup |
| `th-pre-rl` | global | 30 | seconds between pregen progress lines |

## Known, accepted
- Memory: an in-process decode may use up to ~864 MiB (200 MP × 4 bytes + slack); with 4 workers
  that is ~3.5 GiB at worst. Lower `th-mt` on small machines.
- The queue is unbounded: a client that asks for a thousand thumbnails and leaves still gets them
  made (and cached). Upstream behaves the same.

## Gaps against upstream's ffmpeg features (session 005 audit)
The user asked for "the same features and more as copyparty". Still missing:
1. ~~Audio transcoding~~ — done in session 006 (below).
2. ~~Audio spectrograms~~ — done in session 007 (below), with the seek-bar waveform.
3. ~~JPEG XL output~~ — done in session 007 (below).
4. ~~Camera RAW~~ — done in session 007 (`rawler`, the decoding table above).
5. ~~Pre-generating~~ — done in session 007 (below). All five gaps are closed.

"More than upstream" candidates: video previews that play in any browser (transcode or remux
HEVC/MKV on request), hardware-accelerated decoding where the host offers it.

_Updated in session-005 — 2026-11-21._

## Songs: cover, spectrogram, waveform (session 007; `decode.rs`)
- A song's thumbnail follows `th_spec_p` (volume flag, global `th-spec-p`; upstream's): **0**
  the embedded cover only (none without one), **1** (default) the cover, else a spectrogram,
  **2** always the spectrogram. Whether there is a cover is one ffprobe run (any picture stream).
- The spectrogram: ffmpeg `showspectrumpic` **without the legend**, drawn at twice the box in the
  box's own shape (so the crop to the box loses nothing; upstream draws a fixed 640×512 with axis
  text, cropped). `th_spec_fl` = logarithmic frequency axis. Only the first 900 s are looked at
  (`-t 900` on the input): the filter holds the whole input in memory (ffmpeg ticket 10797;
  upstream re-encodes long files to a temporary FLAC first, stopping at 900 s too). Tracker
  formats (upstream's `th-spec-cnv` list) are not audio kinds here, so that workaround is moot.
- **`?th=p` on a song is the waveform** for the player's seek bar (upstream `conv_waves`, its
  2048×64 size and filter chain: compand, volume, showwavespic white on transparent, a sharpen
  pass), always PNG, not fitted to the box. Resampled to 8 kHz first, always (upstream only for
  long files): an envelope 2048 px wide needs no more, and memory is ~64 KB per second.
- Cache: the spectrogram choice is part of the key (changing `th_spec_p` gives new entries); the
  waveform has its own key.
- The apps (both): the seek bar shows the waveform as a mask over the played / unplayed colours
  (settings "seek bar": waveform / plain); grid cards and the player bar show the spectrogram of
  a song without a cover (smoke 128/128). Test `songs_get_a_cover_a_spectrogram_or_a_waveform`.

## JPEG XL output (session 007; `jxl.rs`)
- `?th=x[f][3]` (upstream's; the stock UI asks for it in browsers that show JPEG XL, i.e.
  Safari). No maintained pure-Rust lossy encoder exists (jxl-oxide decodes only; zune-jpegxl is
  lossless, bigger than WebP), so the thumbnail is rendered in-process as PNG and **ffmpeg's
  libjxl** encodes it in the sandbox: ffmpeg only sees our own PNG, never the user's file.
- Quality: `th-qv` through libjxl's own quality→distance curve (40 → distance 5.5, 90 → 1.0),
  effort 5. Upstream has a separate `th-qvx`; not ported (one quality knob).
- Available when the config allows it (`th-no-jxl` turns it off) and a probe encode works
  (once, logged); otherwise `?th=x` gets the "none" placeholder. ~0.1–0.6 s per thumbnail.

## Camera RAW (session 007)
- `rawler` 0.8 (pure Rust, dnglab's decoder; ~25 direct pure-Rust deps). The already-opened
  file is mapped through `/proc/self/fd/N` (containment kept; only the preview's bytes are read).
- Order: the camera's embedded preview, else the "full" embedded image, when its long side is at
  least half the wanted size; else the sensor data is developed (`RawDevelop`), after a dims-only
  pass refuses more than 200 MP. EXIF orientation from the RAW metadata is applied.
- Measured (release build, public CC0 samples from raw.pixls.us in `local/raw-samples/`, not in
  git): Nikon D5300 NEF 0.39 s, Canon R10 CR3 0.41 s for `?th=w`; correct colours and
  orientation. Test `camera_raw_samples` runs over that folder when present.
- Upstream's `th-r-raw` / `th-raw-add` (choose which extensions) are not ported: the list is
  fixed (`spec.rs kind_of`). The apps (both) count the RAW extensions as pictures (grid thumbnails,
  the lightbox shows the server's large preview).

## Made ahead of time (session 007; `fp-http/src/pregen.rs`)
- `th_pregen` (volume flag; global `th-pregen`, upstream's): a list of `?th=` shapes
  (`<j|w|p|x>[f][3]`, e.g. `w,wf3,x`), validated at config load (`PregenSet`, a 16-bit set so
  the thumbnail flags stay `Copy`). At startup every file of such a volume gets those shapes.
- One thumbnail at a time, awaited before the next: the shared worker queue never holds more
  than one pregen job, so what people are looking at goes first, and uploads never wait (niced
  workers). The walk goes through the VFS (containment as for requests), skips the `hist` folder
  and symlinked folders. Same checks and cache entries as `?th=` (`thumb.rs job_for`, shared).
- `th-pre-rl` (upstream: a log rate limit while pregen runs) = how often a progress line is
  written (default 30 s); a summary line per volume at the end.
- Upstream notes `th-maxage` should be raised with pregen (else the cleaner deletes what was
  made ahead): same here, not enforced. Only at startup (as upstream); new uploads get their
  thumbnails on first view.
- Live (release): 3 files × `w,x` (two RAWs, one JPEG) → 6 made in 2 s. Test
  `pregen_makes_the_listed_shapes_ahead_of_time`.

## Embedded subtitles (2026-12-10; `crates/fp-thumb/src/subs.rs`)

For the web player (docs/VIDEO-PLAYER.md). Browsers play an MKV's picture and sound but drop its
subtitle streams.

- `?th=subs` on a video: its **text** subtitle streams as JSON,
  `[{"s", "codec", "lang", "title", "forced", "default"}]` (sandboxed ffprobe). `s` counts every
  subtitle stream in file order, as ffmpeg's `0:s:N`. Picture subtitles (PGS, VobSub, DVB) are
  left out: WebVTT is text, and pictures would need OCR (the owner: "pgs ignore"). Text codecs are
  an allowlist (`is_text`), so an unknown codec is left out instead of failing later.
- `?th=vtt&sub=N`: stream N as WebVTT (`ffmpeg -map 0:s:N -c:s webvtt`). The packets are spread
  through the whole file, so the first extraction reads all of it (10–30 GB for a Blu-ray rip:
  minutes on the array's disks). It has its own wall-clock limit, `EXTRACT_TIMEOUT` = 30 min (the
  transcode `ac-convt` of 150 s is too short); the sandbox's CPU limit still applies, and reading
  uses little CPU.
- **Waiting:** the handler waits up to 20 s (`SUBS_WAIT`, under nginx's 60 s), then answers
  **202** with `Retry-After: 5` while the run goes on. The player asks again. A later request
  joins the running job (the shared `busy` map) or finds the result cached.
- **Cache:** beside the transcodes (`<hist>/ac/`, `ac-maxage`); the key is the path, mtime,
  size, and `list` / `sN`. A missing stream is cached as "none" (404).
- **Work:** the transcode pool (at most 2 threads), so two long extractions cannot hold up the
  thumbnails. `make_audio` and `make_subs` share `make_file` (temp file, persist, and when to retry).
- **Shares:** `sub` is a visitor key (reading), like `th`.
- **Tests:** `subs::tests` (the list: text only, counting, empty = `[]`), and the browser test
  `web/test/video-test.mjs`: embedded SRT + ASS in an MKV, and a faked 202 that is retried.

## Audio transcoding (session 006; `crates/fp-thumb/src/acode.rs`)
For players that cannot decode a file (wma, ape, wv, alac, FLAC on old Safari, a video's
soundtrack): `?th=opus|owa|caf|mp3|flac|wav` on an audio or video file.
- **Formats** (upstream's): `opus` = Opus in Ogg, `owa` = Opus in WebM (iOS 18+), `caf` = Opus
  in CAF (iOS 12–17), `mp3` (always 44.1 kHz stereo: whoever cannot play opus is picky),
  `flac`, `wav` (16/24/32-bit from the source; lossy sources 24-bit). An opus source is copied,
  not re-encoded. Tags are kept for opus/mp3 minus values ≥ 1 KiB (upstream's `big_tags`:
  lyrics), dropped for owa/caf. Short CAF files (< 20 s) get 7 s of inaudible pink noise mixed in
  (upstream: iOS refuses "insufficiently complex" files).
- **Fallbacks:** each format's encoder + muxer is probed once (0.1 s of silence, at startup, in
  the background); `caf` and `owa` are answered with mp3 when off (`no-caf`, `no-owa`) or not
  available. **ffmpeg 8.1.3 (this machine) cannot put opus in CAF at all** ("muxing codec
  currently unsupported", also to a file): caf → mp3 here. `X-Transcode` names what was made.
- **Statuses:** 415 when it cannot be made (folder, not media, `dthumb`, the format off, no
  audio stream), as upstream; `g` is enough (it is a download); 200/206 with `Accept-Ranges`,
  `ETag: "ac-<key>"`, 304 on a match, `Last-Modified` = the source's.
- **Output** goes to a seekable file, not a pipe (SECURITY §48): through a pipe WebM had no
  duration and no cues, MP3 no Xing frame, FLAC no sample count — measured with ffprobe.
- **Work:** its own pool (`acode-*`, at most 2 threads, nice 10), so a minute-long transcode
  never holds up a page of thumbnails; concurrent requests wait for the one run. Timeout
  `ac-convt` (150 s; the sandbox's CPU limit 180 s); output cap 4 GiB.
- **Cache:** `<hist>/ac/<ab>/<cd>/<sha256>.<ext>`, key = volume path, mtime, size, format and
  its quality; an empty entry = "cannot" (not retried); cleaned by the same `th-clean` timer with
  its own `ac-maxage` (default 1 day, as upstream).
- **Config:** `no-acode`, `q-opus` (128, 0 = opus formats off), `q-mp3` (`q2`; `q0`…`q9` VBR or
  `<n>k` CBR; 0 = off), `allow-flac`, `allow-wav`, `no-caf`, `no-owa`, `ac-convt`, `ac-maxage`.
  `no-bacode` warns (zip/tar transcoding is not ported). Read at startup, not on a reload.
- **Clients:** the stock UI gets `have_acode` / `have_c2flac` / `have_c2wav` from what this server
  can really make. The native UI's Lightbox (`web/src/lib/acode.js`, also in `ui/`) plays the
  original when `canPlayType` knows the type, else (or after a playback error) the server's
  transcode — opus in Ogg, opus in WebM, else mp3 — and says so under the player.
- **Measured:** a 30 s stereo FLAC → opus 515 KB / owa 522 KB / mp3 190 KB in ~0.38 s each (debug
  build); a 5 s mp4's soundtrack in 1.4 s.

## Tests
- `crates/fp-thumb/src/tests.rs`: PNG→WebP cached and shared, EXIF orientation, broken files
  remembered, SVG cannot read other files, office embedded previews, a video frame and a PDF
  page through the sandbox (skipped when ffmpeg / pdftoppm are missing), the cleaner.
- `crates/fp-http/tests/thumbs.rs`: file thumbnails + 304 revalidation, folder covers,
  permissions (`g`-only, write-only drop box, `dthumb`), a share hitting the same cache entry,
  handouts needing a live token, office pages rendered by a fake converter (JWT checked, file
  fetched once), and a converter reply pointing elsewhere not followed.

_Written in session-001 — 2026-11-20._
_Updated in session-002 — 2026-11-20 (verified, docs wired in)._

_Updated in session-004 — 2026-11-21 (sandbox moved to `fp-sandbox`; ffmpeg input through `fd:` only, SECURITY §45)._


_Updated in session-007 — 2026-11-22._

# Container image

`Dockerfile` at the repo root; build with `podman build -t fileparty .` (or docker).

## Stages
1. `node:24-alpine`: builds the web UI (`web/` to `dist/`).
2. `rust:1-trixie`: `cargo build --release --locked -p fileparty`, with `web/dist` in place so
   the UI is embedded. Cargo's registry and target directories are build caches. `CARGO_BUILD_JOBS`
   (default 6) is a build argument; give the build a memory limit (`--memory 7g`) on small
   machines.
3. `mwader/static-ffmpeg` (pinned; `FFMPEG_IMAGE` build argument): `ffmpeg` and `ffprobe`.
4. Runtime `debian:trixie-slim`: the binary, ffmpeg/ffprobe, `pdftoppm` (poppler-utils),
   `bubblewrap`, `tzdata`, `ca-certificates`.

## ffmpeg: full, not stripped
The user's requirement (session 005): "ffmpeg with all codecs not stripped like copyparty".
Upstream's images install a custom reduced build (`scripts/docker/base/build-no265.sh`,
`ffmpeg-features.txt`: no H.265 encoder, a short list of muxers and demuxers). Ours copies a
fully static ffmpeg 9 that has every codec whose licence allows redistribution: x264, x265, AV1
(aom, dav1d, svt-av1, rav1e), VP8/9, JPEG XL, HEIF/AVIF, opus, vorbis, mp3, flac and more. A
static build is the same on every architecture and needs no shared libraries in the runtime
image. Non-free codecs (fdk-aac) cannot be redistributed in any image.

Upstream's other image dependencies:
- Pillow and libvips: our pictures are decoded in-process by Rust crates.
- libraw (camera RAW): not needed; RAW files are decoded in-process by `rawler` (session 007,
  [THUMBNAILS.md](THUMBNAILS.md)). JPEG XL thumbnails use the static ffmpeg's libjxl.

## Verified (session 005)
`podman build --memory 7g -t localhost/fileparty:dev .`: the image is 464 MB and has ffmpeg
9.0.2 with 218 encoders. Started with no config, it refuses with "the config (/cfg) defines no
volumes …". With `-i 0.0.0.0 -v /w::r` it serves files and the built-in UI. In rootless podman,
bubblewrap is unavailable, and the log says "sandbox: rlimits only".

The smoke test found that `podman stop` had to SIGKILL the server: only SIGINT was handled. Now
SIGINT and SIGTERM both stop it gracefully (`stop_signal_watch`); a stop takes ~5 ms when idle.

The first build hung for 7 hours on a network timeout while pulling `rust:1-trixie` (podman
retried forever). If a build stalls at a `FROM`, run `podman pull` for that image on its own first.

## Verified again (session 007, 2026-11-22)
Rebuilt with `libssl3t64` (OpenSSL SHA-512) and `rawler`: **477 MB**. In rootless podman the
sandbox is now "Landlock ABI 10 + seccomp + rlimits (bubblewrap unavailable)" (seccomp came in
session 006). Inside the container: a Nikon NEF → WebP and JPEG XL (`?th=x`, the static
ffmpeg's libjxl: "JPEG XL thumbnails (?th=x): yes"), a FLAC → spectrogram (`?th=w`) and
waveform (`?th=p`), all 200 with the right types.

## Published images and releases
CI builds and pushes the image to `ghcr.io/<owner>/fileparty`. Both triggers key off the `ci`
**gate** (tests, clippy, build); the Kani proofs run separately in `proofs.yml` and never hold up
a publish (a slow proof is a signal, not a release gate):
- **`image.yml`** runs after the `ci` gate passes on `main` and pushes `:latest` and
  `:sha-<7-char rev>` (what a deployment pins). A failed or skipped `ci` publishes nothing.
- **`release.yml`** cuts a versioned release whenever the workspace version in `Cargo.toml`
  (`[workspace.package] version`) is bumped and the `ci` gate passes: it publishes a GitHub Release
  for `v<version>` with two Linux x86_64 executables — a glibc build (needs `libssl3` and the media
  tools present, like the container) and a fully static musl build — plus `SHA256SUMS`, and pushes
  the immutable image tag `:v<version>` (and `:latest`). The binaries and the image are independent
  parallel jobs (neither waits on the other). It fires only when no release for that version exists
  yet, so an ordinary `main` push is a no-op. Bump the version, merge, done.

The standalone executables still shell out to `ffprobe`/`ffmpeg` and `pdftoppm` for thumbnails
(THUMBNAILS.md); the container bundles them, a bare binary does not.

## Running
```
podman run --rm -p 3923:3923 -v /srv/files:/w -v ./cfg:/cfg fileparty
```
- **Config:** every `*.conf` in `/cfg` (`FILEPARTY_CONFIG=/cfg`). Nothing else is searched for
  ([CLI.md](CLI.md)).
- **No config:** the container refuses to start (upstream's failsafe: a lost config mount must not
  expose `/w`). Without a config, give volumes on the command line:
  `podman run … fileparty -i 0.0.0.0 -v /w::r`.
- **Listen address:** the image's default arguments are `-i 0.0.0.0`, because our built-in default
  of 127.0.0.1 is unreachable from outside a container. Arguments given to `run` replace that
  default, so repeat `-i 0.0.0.0` when passing your own. Command-line options are read after the
  config, so they win over an `i:` in the config.
- **User:** the image does not pick one. Run it as the owner of the files (`-u 1000:1000`, or
  podman's `--userns keep-id`).
- **Sandbox:** bubblewrap needs user namespaces. In a container that may not create them, the media
  tools fall back to Landlock, else rlimits only; a seccomp filter applies under each (SECURITY.md
  §50). The log says which one is in use (`thumbnails: … sandbox: …`, e.g. "Landlock ABI 6 +
  seccomp + rlimits (bubblewrap unavailable)").

_Updated in session-005 — 2026-11-21._

_Updated in session-006 — 2026-11-22 (seccomp in the sandbox line)._

_Updated in session-014 — 2026-12-05 (published images + the release workflow)._

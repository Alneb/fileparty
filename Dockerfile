# fileparty with the built-in web UI and a full ffmpeg (all codecs, not stripped).
# Build:  podman build -t fileparty .
# Run:    podman run --rm -p 3923:3923 -v /srv/files:/w -v $PWD/cfg:/cfg fileparty
# Details and choices: docs/INSTALL.md

# ffmpeg + ffprobe, fully static (every non-licence-restricted codec: x264, x265, AV1 (aom,
# dav1d, svt-av1, rav1e), VP8/9, JPEG XL, HEIF, opus, vorbis, mp3, flac, ...). Upstream's
# images ship a reduced custom build (no H.265 encoder, few muxers).
ARG FFMPEG_IMAGE=docker.io/mwader/static-ffmpeg:9.0.2-1

# --- the web UI (web/ -> dist/, embedded into the binary) ---
FROM docker.io/library/node:24-alpine AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build && test -f dist/index.html

# --- the server ---
FROM docker.io/library/rust:1-trixie AS build
ARG CARGO_BUILD_JOBS=6
# the git revision shown by --version, the log header and the control panel (fp_log::version)
ARG FILEPARTY_REV=
ENV FILEPARTY_REV=${FILEPARTY_REV}
WORKDIR /src
COPY . .
COPY --from=web /src/web/dist web/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p fileparty \
    && cp target/release/fileparty /fileparty

FROM ${FFMPEG_IMAGE} AS ffmpeg

# --- runtime ---
FROM docker.io/library/debian:trixie-slim
# libssl3: SHA-512 for uploads (OpenSSL's assembly, see fp-up2k/src/hash.rs); pdftoppm: PDF thumbnails; bubblewrap: the media tools' sandbox (falls back to rlimits when the
# container may not create user namespaces); aria2 + curl: the Downloads page; tzdata: local times in the log
RUN apt-get update \
    && apt-get install -y --no-install-recommends poppler-utils bubblewrap aria2 curl tzdata ca-certificates libssl3t64 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -g 1000 fileparty && useradd -u 1000 -g 1000 -M -d /var/lib/fileparty -s /usr/sbin/nologin fileparty \
    && mkdir -p /cfg /w /var/lib/fileparty/secrets \
    && chown -R fileparty:fileparty /w /var/lib/fileparty \
    && chmod 700 /var/lib/fileparty/secrets
COPY --from=ffmpeg /ffmpeg /ffprobe /usr/local/bin/
COPY --from=build /fileparty /usr/local/bin/fileparty
# configs: every *.conf in /cfg (explicit; nothing else is ever searched for)
ENV FILEPARTY_CONFIG=/cfg
WORKDIR /w
EXPOSE 3923
LABEL org.opencontainers.image.title="fileparty" \
      org.opencontainers.image.description="copyparty-compatible file server in Rust, built-in web UI, full ffmpeg" \
      org.opencontainers.image.licenses="AGPL-3.0-or-later"
# listen on every interface of the container (the default, 127.0.0.1, would be unreachable);
# arguments given to `run` replace this, so repeat -i 0.0.0.0 when passing your own
# not root: uid/gid 1000 (`--user` overrides). Writable: /w (files), /var/lib/fileparty (put
# `hist` and generated secrets there; docs/CONFIGURATION.md). Nothing needs root (port 3923).
USER 1000:1000
ENTRYPOINT ["fileparty"]
CMD ["-i", "0.0.0.0"]

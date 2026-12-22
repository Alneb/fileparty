# Install and update

## Container

The image is `ghcr.io/alneb/fileparty` (x86-64). `:latest` is the newest build, `:v1.2.3` a fixed
version. It includes ffmpeg, a PDF renderer, aria2 and curl.

| in the container | what it is |
|---|---|
| `/cfg` | every `*.conf` file here is read, in name order |
| `/w` | a usual place for your files; any path works |
| `/var/lib/fileparty` | state: put `hist` here and keep it on a volume |
| port 3923 | HTTP |

`compose.yaml` and a first config are in the [README](../README.md#quick-start).

- **User.** The image runs as uid 1000. Use `user:` / `--user` to run it as the owner of your files.
- **Rootless podman.** Add `--userns=keep-id`, so your own user owns the files inside too.
- **SELinux** (Fedora, RHEL). Add `:Z` to bind mounts. Without it every file answers 404.
- **Arguments** given to `run` replace the image's default `-i 0.0.0.0`, so repeat it.
- **No config** means no start: a container whose config mount is missing should not share anything.

Update by pulling the image and recreating the container. State files are upgraded on start, so
keep a copy of the state folder if you may want to go back.

## Executable

Two builds are on the [releases page](https://github.com/Alneb/fileparty/releases), with
`SHA256SUMS`: `gnu` for current distributions (needs OpenSSL 3), and `musl`, which runs anywhere.

```sh
tar xf fileparty-*-x86_64-unknown-linux-musl.tar.gz
./fileparty -v ~/Music:music:r          # http://127.0.0.1:3923/music/
```

These programs add features when they are installed:

| program | for |
|---|---|
| `ffmpeg`, `ffprobe` | video, HEIC and AVIF thumbnails, media tags, audio transcoding |
| `pdftoppm` (poppler) | PDF thumbnails |
| `bwrap` (bubblewrap) | the strongest sandbox for the tools above |
| `aria2c`, `curl` | [downloads](DOWNLOADS.md) |

### systemd

```ini
# /etc/systemd/system/fileparty.service
[Unit]
Description=fileparty
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/fileparty -c /etc/fileparty/fileparty.conf
User=fileparty
StateDirectory=fileparty
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

Set `hist: /var/lib/fileparty/hist` in the config. The user needs access to your files. Nothing
needs root.

### NixOS

```nix
virtualisation.oci-containers.containers.fileparty = {
  image = "ghcr.io/alneb/fileparty:latest";
  user = "1000:1000";
  ports = [ "127.0.0.1:3923:3923" ];
  volumes = [
    "/etc/fileparty:/cfg:ro"
    "/var/lib/fileparty:/var/lib/fileparty"
    "/srv/files:/w"
  ];
};
```

## Command line

```
fileparty [-c CONFIG]... [-v SRC:DST:PERMS]... [-a USER:PASS]... [OPTION]...
```

| argument | meaning |
|---|---|
| `-c PATH` | a config file, or a folder of `*.conf` files; repeatable. `FILEPARTY_CONFIG` does the same. A config is only read when you name it |
| `-v SRC:DST:PERMS` | share folder SRC at `/DST`, for example `-v ~/music:music:r` or `-v .::rw,alice:r` |
| `-a USER:PASS` | an account |
| `-i IP`, `-p PORT` | where to listen (default 127.0.0.1, port 3923) |
| `--KEY=VALUE` | any `[global]` option from [CONFIGURATION.md](CONFIGURATION.md) |
| `--check-config` | print the folders and warnings, then exit |
| `--import-shares DB` | copy the shares from copyparty's `shares.db` |
| `-V`, `-h` | version, help |

Started with neither a config nor `-v`, it shares the current folder with read and write access, on
127.0.0.1 only.

## Build it yourself

You need Rust (stable), Node 24, `pkg-config` and OpenSSL's headers.

```sh
(cd web && npm ci && npm run build)      # the web app is built into the program
cargo build --release
target/release/fileparty -v /srv/files:files:r
```

Or `podman build -t fileparty .`

# fileparty

A fast, self-hosted file server for your browser. One program gives you a file manager with
previews and players, resumable uploads, share links, search, WebDAV, office editing and a
download manager. It is written in Rust, with a Svelte web app built in.

![The file browser](docs/img/browser.png)

## What it does

- **Browse and manage**: grid and list views, move, copy, rename in bulk, edit text and Markdown,
  look inside zip files, download folders as zip or tar.
- **Watch, listen, read**: a video player with subtitles, a music player that keeps playing while
  you browse, photos and camera RAW, PDF, comics.
- **Upload safely**: uploads continue after a dropped connection, are checked with hashes, and
  only show up when they are complete.
- **Share**: links to files or folders, with optional password, expiry and upload permission.
- **Download to the server**: paste a link, a `curl` command or a magnet link and the server
  fetches it, with aria2, curl or your own qBittorrent ([docs/DOWNLOADS.md](docs/DOWNLOADS.md)).
- **Search** names, sizes, dates and media tags over millions of files in milliseconds.
- **Connect**: WebDAV for your file manager, API tokens for scripts, Prometheus metrics, single
  sign-on through a reverse proxy, office editing with Collabora or OnlyOffice-type editors.
- **Accounts and permissions** per folder: read, write, move, delete, admin.

It reads [copyparty](https://github.com/9001/copyparty)'s config files and speaks its HTTP API, so
copyparty's clients and scripts work with it. It is an independent program that contains no
copyparty code. [docs/COPYPARTY.md](docs/COPYPARTY.md) lists the differences.

## Quick start

```sh
podman run --rm -p 3923:3923 -v ~/Music:/w:ro \
  ghcr.io/alneb/fileparty -i 0.0.0.0 -v /w::r
```

Open <http://localhost:3923>. Everyone who can reach the port can read the folder; nobody can
change it. `docker` works the same way.

For real use, write a config with accounts:

```ini
# config/fileparty.conf
[global]
  hist: /var/lib/fileparty/hist   # index, thumbnails, sessions
  shr: /share                     # turns share links on
  e2dsa                           # index files, for search and folder sizes
  e2ts                            # read media tags

[accounts]
  alice: a-long-password
  bob: another-long-password

[/]                               # shown at the top
  /w
  accs:
    r: bob
    rwmda: alice                  # read, write, move, delete, admin
```

```yaml
# compose.yaml
services:
  fileparty:
    image: ghcr.io/alneb/fileparty:latest
    user: "1000:1000"             # the owner of your files
    ports: ["3923:3923"]
    volumes:
      - ./config:/cfg:ro
      - ./state:/var/lib/fileparty
      - /srv/files:/w
    restart: unless-stopped
```

There are also plain Linux executables on the
[releases page](https://github.com/Alneb/fileparty/releases). See
[docs/INSTALL.md](docs/INSTALL.md).

## Documentation

| | |
|---|---|
| [Install and update](docs/INSTALL.md) | containers, executables, systemd, NixOS, building it |
| [Configuration](docs/CONFIGURATION.md) | folders, accounts, permissions and every option |
| [Reverse proxy and single sign-on](docs/REVERSE-PROXY.md) | nginx, Caddy, Authelia and similar |
| [Downloads](docs/DOWNLOADS.md) | links, curl commands, torrents through qBittorrent |
| [Share links](docs/SHARES.md) | passwords, expiry, upload links |
| [API tokens](docs/TOKENS.md) and [HTTP API](docs/API.md) | scripts and apps |
| [WebDAV](docs/WEBDAV.md) | mount it as a drive |
| [Office editing](docs/WOPI.md) | Collabora, OnlyOffice-type editors |
| [Thumbnails and audio](docs/THUMBNAILS.md) | formats, cache, transcoding |
| [Metrics](docs/METRICS.md) and [logs](docs/LOGGING.md) | watching it run |
| [Security](docs/SECURITY.md) | what protects your files, reporting a problem |
| [Coming from copyparty](docs/COPYPARTY.md) | what carries over |
| [Contributing](CONTRIBUTING.md) | building, tests, where things are |

## Platforms

Linux, x86-64. There is no FTP, SFTP or SMB.

## Licence

[AGPL-3.0-or-later](LICENSE): if you run a modified fileparty for others over a network, offer them
its source. Third-party notices are in [NOTICE](NOTICE).

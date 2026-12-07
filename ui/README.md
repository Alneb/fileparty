# copyparty-ui

A nicer-looking, standalone web front-end for [copyparty](https://github.com/9001/copyparty).
It is a pure client-side SPA (Svelte + Vite) that talks to copyparty's existing
HTTP API — **it adds no server-side code**. Particularly aimed at making the
*share recipient* view and general browsing look good.

## What it does

- Browses any copyparty path via `?ls` (folders, files, tags, README/prologue).
- Clean **grid** and **list** views, sortable by name / date / size.
- Thumbnails via `?th`, with a keyboard-navigable **lightbox** for images,
  video, audio, PDF and text.
- **Comic reader** for `.cbz` (single-page and vertical-strip modes), streamed
  page-by-page via `?zls` / `?zget` — no full download needed.
- **File operations** (shown only when `perms` allow them): upload, new folder,
  rename, move, copy, delete.
- **Text/markdown editor** (copyparty `tput`, with server-side history) and
  live markdown preview.
- README.md / prologue shown at the top, epilogue/bottom README at the bottom,
  rendered as markdown — like copyparty does.
- **Share-aware:** a share link is just a path under copyparty's `--shr` prefix,
  so it browses shares transparently and shows a **password prompt** for
  protected ones (the password is kept in `sessionStorage` and sent as `?pw=`
  on every request, so it also works cross-origin).

It deliberately does **not** reimplement copyparty's resumable up2k uploader,
the share-*management* dashboard, or admin tools — uploads use the simple
multipart endpoint.

## Develop

There is **no proxy** — the browser calls copyparty directly. Tell the UI
where the server is:

```bash
npm install
VITE_COPYPARTY_SERVER=http://127.0.0.1:3923 npm run dev
```

Since that is cross-origin, start copyparty with CORS enabled:

```bash
python copyparty-sfx.py --acao '*' --allow-csrf ...
```

> The path you browse lives in the URL hash, e.g. `#/share/abc123/` opens that
> share. `#/` is the server root.

## Deploy — served by copyparty itself (recommended)

Build, then drop the static files into a copyparty volume. Same-origin means
auth cookies and `?pw=` shares work with zero extra config.

```bash
npm run build          # outputs ./dist (relative asset paths, so any subpath works)
```

Copy `dist/` into a folder copyparty serves, e.g. start copyparty with:

```bash
python copyparty-sfx.py -v /srv/files::r -v ./dist:ui:r
```

then visit `http://your-server:3923/ui/`. Because `base` is `./` and the API
base is `""` (same origin) in a production build, all `?ls`/`?th`/`?dl` calls
go to the same copyparty instance.

## Deploy — standalone (separate host)

Serve `dist/` from any static web server. You must then:

1. Enable CORS on copyparty: `--acao '*' --allow-csrf`, and
2. Tell the UI where the server is, once: open it with
   `?server=https://your-copyparty:3923` (persisted to `localStorage`;
   clear with `?server=`). You can also bake it in at build time with
   `VITE_COPYPARTY_SERVER=... npm run build`.

Auth works cross-origin because the password is sent as a `?pw=` URL parameter
rather than a cookie.

## API notes

Everything it relies on is documented in copyparty's
[devnotes “HTTP API”](https://github.com/9001/copyparty/blob/hovudstraum/docs/devnotes.md#http-api).
Endpoints used: `?ls` (+`&dots`), `?th`, `?dl`, `?zip`, `?tar`, `?pw=`,
`?zls`/`?zget` (comics), `?move=`/`?copy=`/`?delete`, `act=mkdir`,
`act=tput` (text save), multipart upload (`POST` with `f=FILE`). The `?ls` JSON shape
(`dirs`/`files`/`perms`/`taglist`/`readmes`/`logues`, entry fields
`name`/`href`/`sz`/`ext`/`dt`/`ts`/`tags`) is read directly, all client-side.

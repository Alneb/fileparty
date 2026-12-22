# HTTP API

Everything the app does is plain HTTP, at the address of the file or folder. Sign in with an
[API token](TOKENS.md), HTTP Basic, or `PW: password`. Add `Accept: application/json` for errors in
JSON. This is [copyparty's API](https://github.com/9001/copyparty/blob/hovudstraum/docs/devnotes.md#http-api),
with additions.

```sh
H="Authorization: Bearer fpt_…"; S=https://files.example.com
```

## Reading

| request | |
|---|---|
| `GET /dir/file` | the file; ranges and `ETag` work |
| `GET /dir/file?dl` | with a download header |
| `GET /dir/?ls` | the folder as JSON: `dirs` and `files` with `href`, `name`, `sz` (bytes), `ts` (time), `tags`. `&dots` includes hidden files |
| `GET /dir/?tree` | the folder tree |
| `GET /dir/?zip`, `?tar` | the folder as an archive |
| `GET /dir/file?th=w` | a thumbnail: `j` JPEG, `w` WebP, `p` PNG; add `f` for uncropped, `3` for three times the size. Without a picture you get an icon and `X-Thumb: none` |
| `GET /dir/song?th=opus` | the song converted: `opus`, `mp3`, … |
| `POST /dir/?srch` with `{"q": "name like *.pdf and size > 1000000", "n": 100}` | search |

## Writing

| request | |
|---|---|
| `PUT /dir/name` | upload. A taken name gets a new one, returned in `Location`; `?replace` replaces |
| `POST /dir/?want=json` | upload as a form (`f` fields) |
| `POST /dir/` with `act=mkdir`, `name=…` | new folder |
| `POST /dir/a?move=/dir/b` | move or rename |
| `POST /dir/a?copy=/dir/b` | copy |
| `POST /dir/a?delete` | delete, folders too; with a JSON list of paths, several |

```sh
curl -H "$H" -T report.pdf $S/docs/
curl -H "$H" "$S/docs/?ls" | jq -r '.files[].name'
curl -H "$H" -X POST "$S/docs/report.pdf?move=/archive/report.pdf"
```

Large files are better sent with resumable uploads: use the app,
[rclone over WebDAV](WEBDAV.md), or copyparty's `u2c.py`, which works here.

## Other pages

| | |
|---|---|
| `/?share`, `/?shares`, `/?eshare` | [share links](SHARES.md) |
| `/.cpr/fetch` | [downloads](DOWNLOADS.md#for-scripts) |
| `/.cpr/tokens`, `/.cpr/auth` | [tokens](TOKENS.md#api) |
| `/.cpr/metrics`, `/.cpr/health` | [metrics](METRICS.md) |
| `/?h&j` | the control panel's data |

Requests that change something are refused when a browser sends them from another website. Scripts
are not affected. `acao` allows more origins.

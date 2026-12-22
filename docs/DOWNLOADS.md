# Downloads

The Downloads page lets the server fetch files for you. Paste something, choose a folder, and
close the page if you like: the download goes on. When it is complete, the file appears in the
folder like any upload.

![The Downloads page](img/downloads.png)

## What you can paste

| | example |
|---|---|
| a link | `https://example.com/disk.iso` |
| several, one per line | |
| a `curl` command | from the browser's developer tools: Network tab, right-click a request, **Copy as cURL**. Its cookies and headers are used, so this works for downloads that need a sign-in |
| a `wget` or `aria2c` command | |
| a magnet link, an info hash or a `.torrent` file | needs [qBittorrent](#torrents-with-qbittorrent) |

The page shows what it understood before you start. Options that would read or write other files on
the server, or change the network route, are refused.

Plain links are fetched by **aria2**, over several connections when the server allows it. Requests
with cookies, a sign-in or a body are made by **curl**. For video sites such as YouTube, use
[yt-dlp](https://github.com/yt-dlp/yt-dlp) or a program built on it.

A download can be paused, continued and tried again, also after a restart. Taking a finished one off
the list keeps the file.

## Turning it on

```ini
[global]
  hist: /var/lib/fileparty/hist
  fetch
  fetch-accs: alice, bob
```

`aria2c` and `curl` must be installed. The container image has them.

| option | default | |
|---|---|---|
| `fetch` | off | turns the page on |
| `fetch-accs` | admins only | other accounts that may use it, `*` for everyone signed in |
| `fetch-dir` | | the folder the page suggests |
| `fetch-max` | `3` | downloads at the same time, up to 50 |
| `fetch-maxsize` | none | largest file, such as `20g` |
| `fetch-lan` | none | see below |

People can only download into folders they may write to. A folder's upload limits and free-space
limit count here too. Everyone sees their own downloads, admins see all.

### Addresses on your own network

A download made by the server could reach things a visitor cannot: your router, or other services on
the machine. Private addresses are therefore refused, also when a public link redirects there. To
allow some:

```ini
  fetch-lan: 192.168.1.0/24, 10.0.0.5     # these as well
  fetch-lan: yes                          # any address
```

## Torrents with qBittorrent

fileparty hands torrents to a qBittorrent you already run, and shows them in the same list. It works
with qBittorrent 4.1 and newer.

```ini
[global]
  fetch-qbt: http://qbittorrent:8080
  fetch-qbt-user: admin
  fetch-qbt-pw: file:/run/secrets/qbittorrent
  fetch-qbt-map: /media/incoming=/downloads
```

| option | |
|---|---|
| `fetch-qbt` | the address of its web interface, as fileparty reaches it |
| `fetch-qbt-user`, `fetch-qbt-pw` | the sign-in. Leave both out if qBittorrent lets fileparty's address in without one. With only `fetch-qbt-pw`, it is sent as an API key (qBittorrent 5.2 and newer) |
| `fetch-qbt-map` | the same folder on both sides: the address in fileparty, `=`, and the path inside qBittorrent. Several are separated by commas |

`fetch-qbt-map` is needed because the two programs, often in two containers, know the same folder by
different names. In the example, a torrent saved to `/media/incoming/films` goes to
`/downloads/films` in qBittorrent. Torrents can only be saved in mapped folders.

Admins see and control every torrent. Others see the ones they added, which qBittorrent shows with
the tag `fileparty:NAME`. qBittorrent itself connects to peers and trackers, so the address rules
above do not apply to torrents.

## If something fails

| message | what to do |
|---|---|
| … is on a private network | add the address to `fetch-lan` |
| HTTP 403, or a small HTML file arrives | the site wants a sign-in: use **Copy as cURL** in the browser where the download works |
| qBittorrent does not answer | check that fileparty's container can reach the address in `fetch-qbt` |
| qBittorrent refused the login | check the user and password. After several wrong attempts qBittorrent blocks the address for a while |

## For scripts

| request | |
|---|---|
| `GET /.cpr/fetch` | the list |
| `POST /.cpr/fetch` with `{"text": "https://…", "dir": "/inbox"}` | start; optional `name`, and `torrent` (a `.torrent` file in base64) |
| `POST /.cpr/fetch/check` with `{"text": "…"}` | explain a text without starting it |
| `POST /.cpr/fetch/ID` with `{"action": "pause"}` | `pause`, `resume`, `remove`; for torrents also `remove-files` |

```sh
curl https://files.example.com/.cpr/fetch \
  -H "Authorization: Bearer $TOKEN" \
  --json '{"text": "https://example.com/disk.iso", "dir": "/inbox"}'
```

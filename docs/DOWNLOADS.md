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

**Add** opens a window with the options for what you pasted. You can also paste a link anywhere on the
page, or drop a `.torrent` file on it. For links:

| option | |
|---|---|
| Speed limit | can be changed later, in the download's details |
| Connections | how many aria2 uses at most, 1 to 16 |
| User name, Password | for sites that ask for them with a browser's own sign-in window |
| Referer, User agent, Cookies, More headers | sent with the request |
| Checksum | MD5, SHA-1, SHA-256 or SHA-512: the download fails if the file does not match. Not together with a sign-in or cookies |
| Accept an invalid certificate | for servers with a self-made or expired one |

Without **Start at once**, a download is added paused.

A download can be paused, continued and tried again, also after a restart. Taking a finished one off
the list keeps the file.

A finished torrent whose files are no longer where qBittorrent put them shows as **Finished, moved**.
**Clear finished** takes these, torrents that finished and stopped seeding, and links that ended off the
list, and the torrents out of qBittorrent. It deletes no file, and leaves what is still seeding.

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

When adding a torrent you can set its category, tags, speed limits, the ratio or seeding time to stop
at, whether its files get a folder of their own, and whether it waits once its files are known, so
that you can leave some out.

The list shows what qBittorrent knows: progress, seeds and peers (connected, and in brackets everyone
there), speeds, time left, ratio, category and more; the columns button chooses. The left side filters
by state, kind, site, category, tag and tracker. A click on a row opens its details below: files with
their priorities, peers, trackers and options. A right-click, or the ⋯ button, has the rest: force
start, check again, queue, rename, move. Ctrl, Shift or dragging selects several. A click on
**qBittorrent** at the left shows its connection and totals, and sets its limits (admins only).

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
| `POST /.cpr/fetch/ID` with `{"action": "pause"}` | `pause`, `resume`, `remove`, `limit-down`; for torrents also those below |
| `GET /.cpr/fetch/ID` | a torrent's properties, files, trackers and peers |
| `POST /.cpr/fetch/qbittorrent` | admins: `{"action": "limits", "value": {"down": 0, "up": 500000}}` in bytes a second, or `slow` to switch the other set of limits on or off |

Actions for torrents, with their `value`:

| action | value |
|---|---|
| `remove-files`, `recheck`, `reannounce`, `queue-top`, `queue-up`, `queue-down`, `queue-bottom`, `toggle-sequential`, `toggle-first-last` | none |
| `force`, `super-seeding` | `true` or `false` |
| `limit-down`, `limit-up` | bytes a second, `0` for no limit |
| `limit-ratio` | a number, or `null` for qBittorrent's own setting |
| `category`, `rename` | a text; an empty category takes it away |
| `tag`, `untag` | tags separated by commas |
| `move` | a folder here, inside `fetch-qbt-map` |
| `file-priority` | `{"files": [0, 2], "priority": 6}`: `0` leaves them out, `1` normal, `6` high, `7` highest |

Next to `text`, a new download takes `options` and, for links, `link`:

| `options` | |
|---|---|
| `paused`, `dl_limit` | links and torrents; limits are bytes a second |
| `up_limit`, `category`, `tags`, `rename`, `ratio_limit`, `seeding_time` (minutes) | torrents |
| `sequential`, `first_last`, `skip_check`, `top` | torrents, `true` or `false` |
| `layout` | torrents: `default`, `original`, `folder` or `flat` |
| `stop` | torrents: `never`, `metadata` or `checked` |

| `link` | |
|---|---|
| `connections`, `checksum`, `user`, `password`, `referer`, `agent`, `cookie`, `insecure` | as in the window |
| `headers` | `Name: value`, one on each line |

Tokens can add downloads, but not change torrents.

```sh
curl https://files.example.com/.cpr/fetch \
  -H "Authorization: Bearer $TOKEN" \
  --json '{"text": "https://example.com/disk.iso", "dir": "/inbox"}'
```

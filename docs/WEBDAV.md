# WebDAV

Every folder is also available over WebDAV, at the same address as in the browser and with the same
permissions. There is nothing to turn on.

| | |
|---|---|
| Dolphin (KDE) | `webdavs://files.example.com/` |
| Files (GNOME) | `davs://files.example.com/` |
| rclone | `rclone config create files webdav url=https://files.example.com vendor=owncloud user=alice pass=…` |
| davfs2 | `mount -t davfs https://files.example.com/ /mnt/files` |
| Android, iOS | any WebDAV app, with the plain `https://` address |

Use your user name and password, or any name and an [API token](TOKENS.md). With rclone, choose the
vendor `owncloud`: it keeps the files' dates and replaces changed files.

## Two flags

| folder flag | |
|---|---|
| `davauth` | ask WebDAV programs to sign in, also where visitors may read. Most programs only send a password when asked, so without this they stay anonymous in a public folder |
| `daw` | saving over an existing file replaces it (needs the `d` permission). Without it, an upload to a taken name gets a new name, unless the program locked the file first |

## Good to know

- Locking works, and is shared with [office editing](WOPI.md): a document open in the editor cannot
  be overwritten from a mounted drive.
- A replaced file changes in one step. A broken upload leaves the old file as it was.
- Listing a whole tree in one request (`Depth: infinity`) is refused. Programs then ask folder by
  folder.
- Behind single sign-on, WebDAV programs cannot use the sign-in page. Give them a token and set up
  the [gate](REVERSE-PROXY.md#scripts-next-to-single-sign-on).

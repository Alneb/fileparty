# Coming from copyparty

fileparty reads [copyparty](https://github.com/9001/copyparty)'s config format and command line, and
speaks its HTTP API and upload protocol. `u2c.py`, bookmarks and most scripts work.

## Moving over

1. Check your config: `fileparty -c copyparty.conf --check-config`. It lists every option it does
   not know or does differently.
2. Give fileparty its own empty `hist` folder. It builds a new index at the first start.
3. Copy your share links: `fileparty -c copyparty.conf --import-shares /path/to/shares.db`.
4. Start it on another port, compare, then switch.

Both can serve the same files at the same time, with separate `hist` folders.

## What is different

**Not included:** FTP, SFTP, SMB, TFTP, zeroconf, event hooks, external tag and thumbnail scripts,
RSS and OPDS feeds, the original web interface and its themes, Windows and macOS.

**Stricter on purpose:**

- Links on the disk that lead out of a shared folder are refused, unless the folder has
  `follow-symlinks`.
- Share links have their own path and do not accept account passwords.
- Session cookies do not contain the password. Old cookies are not valid here.
- HTML files are shown as text, unless the folder gives the `h` permission.
- `--allow-csrf` is not supported. List the sites you trust in `acao`.
- It listens on 127.0.0.1 unless you set `i`.
- A container without a config, or a config without folders, does not start.
- An unknown option on the command line is an error.

**Added:** [downloads](DOWNLOADS.md) with aria2 and qBittorrent, [API tokens](TOKENS.md),
[office editing](WOPI.md) with locking, passwords from files, bitrot checks on a schedule
(`scrub`), and log clean-up (`lo-keep`).

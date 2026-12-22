# Logs

The log goes to the terminal, and to a file with `lo`:

```ini
[global]
  lo: /var/log/fileparty/%Y-%m-%d.log
  lo-keep: 30
```

```
12:48:44.123  info   access    alice@192.0.2.5  GET /music/a.flac  200 OK, sent 31 MiB in 1.3 s (24 MiB/s)
12:48:45.002  info   security  192.0.2.7: wrong password
12:48:51.010  info   index     index /music: hashing, 120 of 312 files, 5.1 of 14 GiB (36%), about 18 s left
```

Each request gets one line when it ends. Passwords never appear.

| option | default | |
|---|---|---|
| `lo` | none | the file. Date parts (`%Y`, `%m`, `%d`) make a new file when they change |
| `lo-keep` | forever | days to keep; finished files are compressed |
| `q` | off | terminal: only warnings and errors |
| `log-utc` | off | times in UTC |
| `lf-url` | thumbnails and the app's own files | requests to leave out (a regular expression; empty logs everything) |
| `ansi`, `no-ansi` | automatic | colours |

`RUST_LOG=debug` in the environment shows more. `SIGHUP` reopens the file, for logrotate.

## fail2ban

fileparty bans addresses itself after repeated wrong passwords (`ban-pw`). To act on the same events
elsewhere, look for lines with `security`.

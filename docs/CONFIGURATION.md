# Configuration

A config is a text file, given with `-c` or `FILEPARTY_CONFIG`. Check it with
`fileparty -c my.conf --check-config`. Changes need a restart.

```ini
[global]
  hist: /var/lib/fileparty/hist
  e2dsa                     # an option without a value

[accounts]
  alice: a-long-password
  bob: file:/run/secrets/bob-password

[groups]
  family: alice, bob

[/photos]                   # the address: http://host:3923/photos/
  /srv/photos               # the folder on the disk
  accs:
    r: @family
    rwmda: alice
  flags:
    th_pregen: w

[/inbox]
  /srv/inbox
  accs:
    w: *                    # everyone may upload, nobody can look
```

- `#` starts a comment. `% other.conf` includes another file.
- `[/name]` is a shared folder. `[/]` is the top level. Folders can sit inside each other
  (`[/photos/raw]`), each with its own path and permissions.
- Options work with `-` or `_` (`th-mt`, `th_mt`).

## Accounts and passwords

A password is either:

- plain text;
- `file:/path`: the content of that file. A missing file is created with a random password;
- an argon2 hash (`$argon2id$…`).

`[groups]` names sets of accounts. Accounts from a single sign-on proxy need no entry here, see
[REVERSE-PROXY.md](REVERSE-PROXY.md).

## Permissions

Each line in `accs:` is a set of letters and who gets them: account names, `@group`, `@acct`
(everyone signed in) or `*` (everyone, signed in or not).

| letter | allows |
|---|---|
| `r` | see and download |
| `w` | upload, create folders |
| `m` | move and rename |
| `d` | delete, replace files |
| `a` | admin: server status, upload times and addresses, other people's shares |
| `g` | download with the exact address, without seeing the list |
| `G` | like `g`, and learn the address of your own upload |
| `h` | like `g`, and open `index.html` as a web page |
| `.` | see hidden files |
| `A` | everything above except `h` and `G` |

Lines add up. A folder inside another one uses only its own `accs:`.

## Global options

These go under `[global]`. The [per-folder flags](#folder-flags) also work there, as defaults for
every folder.

### Server

| option | default | |
|---|---|---|
| `i` | `127.0.0.1` | addresses to listen on, `0.0.0.0` for all |
| `p` | `3923` | ports |
| `name` | `fileparty` | the name shown in the app; `nih` hides it |
| `hist` | none | folder for the index, thumbnails, sessions, tokens and shares. **Set this**, or sessions and tokens are lost at each restart |
| `nc` | `1024` | connections at the same time |
| `s-thead`, `s-tbody` | `120`, `128` | seconds to wait for a request, and for a stalled transfer |
| `ver` | off | show the version in the control panel to everyone; admins always see it |

### Signing in

| option | default | |
|---|---|---|
| `logout` | `8086` | sign out after this many hours without a visit |
| `logout-max` | 90 days | sign out after this many hours in any case |
| `chpw` | off | people may change their own password |
| `chpw-len`, `chpw-no` | `8`, none | shortest new password, accounts that may not change theirs |
| `no-bauth` | off | refuse HTTP Basic sign-in (WebDAV clients need it) |
| `ban-pw` | `9,60,1440` | wrong passwords, within minutes, ban for minutes. `no` turns it off |
| `ban-404`, `ban-403`, `ban-422`, `ban-url` | on | the same for probing addresses |
| `dont-ban` | none | who is never banned |

Proxy and single sign-on options (`xff-src`, `xff-hdr`, `idp-h-usr`, …) are in
[REVERSE-PROXY.md](REVERSE-PROXY.md).

### Features with their own page

| options | |
|---|---|
| `fetch…` | [Downloads](DOWNLOADS.md) |
| `shr…` | [Share links](SHARES.md) |
| `wopi…` | [Office editing](WOPI.md) |
| `th-…`, `q-opus`, `q-mp3`, `allow-flac`, … | [Thumbnails and audio](THUMBNAILS.md) |
| `stats…` | [Metrics](METRICS.md) |
| `lo`, `q`, `lf-url`, … | [Logs](LOGGING.md) |

### Uploads

| option | default | |
|---|---|---|
| `unpost` | `43200` | seconds in which people may delete their own upload without the `d` permission |
| `snap-drop` | `1440` | minutes after which an abandoned upload is forgotten |
| `ups-when` | off | everyone may see upload times, not only admins |
| `acao` | none | other web origins that may send requests here |

## Folder flags

These go in a folder's `flags:`, or under `[global]` for all folders. A leading `-` turns off what
the global section turned on (`-e2ds`).

### Index and search

| flag | |
|---|---|
| `e2ds`, `e2dsa` | index the files: search, folder sizes, duplicate detection |
| `e2ts`, `e2tsr` | also read media tags (artist, length, resolution) |
| `scan: 1h` | look for outside changes this often |
| `e2v` | check files against their stored hash and report changes |
| `scrub: 5`, `scrub-every: 7d` | re-check this percentage of the files, this often |
| `nohash: REGEX` | do not hash matching files |
| `unlist: REGEX` | leave matching files out of listings (they stay reachable) |
| `dotsrch` | find hidden files |
| `hist: PATH` | keep this folder's index somewhere else |

### Limits

| flag | |
|---|---|
| `df: 10g` | refuse uploads that would leave less free space |
| `sz: 1k-2g` | smallest and largest file |
| `maxn: 100,3600` | files per address, per seconds |
| `maxb: 10g,3600` | bytes per address, per seconds |
| `vmaxb: 500g`, `vmaxn: 100k` | most bytes and files in the folder |
| `lifetime: 7d` | delete uploads after this time |

### New files

| flag | |
|---|---|
| `chmod-f: 644`, `chmod-d: 755` | permissions on the disk |
| `uid`, `gid` | owner on the disk (needs the right to change it) |
| `rand`, `nrand: 9` | give uploads random names of this length |
| `magic` | add a missing extension by looking at the content |

### The rest

| flag | default | |
|---|---|---|
| `follow-symlinks` | off | let links lead out of the folder. Off, the kernel refuses them |
| `daw`, `davauth` | off | [WebDAV](WEBDAV.md) |
| `zip-who`, `no-zip` | everyone | who may download folders as archives: 0 nobody, 1 admins, 2 signed in, 3 everyone |
| `zipmaxn`, `zipmaxs` | none | largest archive, in files and bytes |
| `du-who` | `all` | who sees the free space: `no`, `a`, `rw`, `w`, `auth`, `all` |
| `tail-who` | `2` | who may follow a growing file live, as in `zip-who` |
| `no-readme`, `no-logues` | off | do not show README and prologue/epilogue files |

Sizes take `k`, `m`, `g`, `t`. Times are seconds, or take `m`, `h`, `d`, `w`.

An option the server does not know gives a warning in the log, and an error on the command line.

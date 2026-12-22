# Security

## Reporting a problem

Please use [GitHub's private report form](https://github.com/Alneb/fileparty/security/advisories/new)
rather than a public issue. Say what an attacker can do and how to repeat it.

## What you should do

- Use HTTPS, through a [reverse proxy](REVERSE-PROXY.md), as soon as others can reach the server.
- Set `xff-src` to your proxy only. With single sign-on, make sure the proxy always sets or clears
  the user header.
- Run it as an ordinary user that can reach only the files you share.
- Give the `h` permission (web pages) only where you trust everybody who can upload.
- Give `fetch` (downloads) only to people you trust: the server then makes requests for them.

## What it does for you

**Files.** Every path is opened below its shared folder by the kernel, so neither `..` nor a link on
the disk leads out of it. The answer for a folder you may not see is the same as for one that does
not exist. The state folder is never served.

**Passwords and sessions.** Passwords can be stored as argon2 hashes. Session cookies are random
tokens, stored hashed, and end when the password changes. Repeated wrong passwords ban the address
for a while.

**Tokens.** API tokens and editing sessions are stored as hashes, limited to their owner's current
permissions, and can be revoked.

**Browsers.** The app runs under a strict content policy. Markdown and README files cannot run code.
Uploaded HTML and SVG is shown as text or in a sandbox. Requests from other websites that would
change something are refused.

**Share links.** Visitors are always anonymous, cannot leave the shared folder and cannot use the
control panel. Passwords are throttled per visitor and per link.

**Media files.** Most pictures are read by memory-safe code. ffmpeg and the PDF renderer get only
the file itself, without network, in a sandbox: bubblewrap, else Landlock, with a system call
filter and memory and time limits. The log names the sandbox in use.

**Downloads.** aria2 and curl can write only into the download's own temporary folder, and connect
only through a small proxy inside fileparty that refuses private addresses unless you allow them,
also after a redirect. Pasted commands are read, never run by a shell, and only known harmless
options pass. Requests with cookies or passwords are removed from the list's data once finished.

## Limits

- WebDAV locks are kept in memory and end with a restart.
- The sandbox depends on the kernel and container. Where neither bubblewrap nor Landlock works, only
  resource limits remain. The log says so.
- Everyone who may upload to a folder can fill its disk, unless you set [limits](CONFIGURATION.md#limits).
- Torrent traffic is qBittorrent's own and is not filtered by fileparty.

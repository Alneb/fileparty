#!/usr/bin/env python3
"""Differential test: run upstream copyparty (a local checkout: $COPYPARTY_SRC, default local/upstream-copyparty/copyparty) and fileparty on the same
fixture tree and config, request the same URLs from both, and compare status codes, selected
headers and normalised bodies; then run the same up2k session against both (handshake reply,
wark, chunk POSTs, round-trip, dedup, name collision, empty file). Intentional differences (docs/API-COMPAT.md, docs/SECURITY.md) are
normalised or listed as EXPECTED, so anything else is a regression.

usage: tests/diff/differential.py [path/to/fileparty binary]   (default target/debug/fileparty)
exit status 0 = no unexpected difference. Stdlib only.
"""

import base64
import re
import hashlib
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))


def upstream_src():
    """Upstream copyparty's source (not part of this repository): $COPYPARTY_SRC, or the
    git-ignored local/upstream-copyparty/copyparty. Missing: stop and say how to get it."""
    p = os.environ.get("COPYPARTY_SRC") or os.path.join(ROOT, "local", "upstream-copyparty", "copyparty")
    if not os.path.isfile(os.path.join(p, "copyparty", "__main__.py")):
        sys.exit("upstream copyparty not found at %s: git clone https://github.com/9001/copyparty "
                 "there (or set COPYPARTY_SRC)" % p)
    return p
BIN = sys.argv[1] if len(sys.argv) > 1 else os.path.join(ROOT, "target", "debug", "fileparty")


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def make_tree(d):
    def w(p, data):
        os.makedirs(os.path.dirname(os.path.join(d, p)), exist_ok=True)
        with open(os.path.join(d, p), "wb") as f:
            f.write(data)

    w("pub/a b.txt", b"0123456789")
    w("pub/sub/c.md", b"# c\n")
    w("pub/sub/deeper/d.bin", bytes(range(256)) * 10)
    w("pub/.hidden", b"h")
    w("pub/100%.txt", b"pct")
    w("pub/ünï.txt", b"u")
    w("pub/q?x&y.txt", b"q")
    w("priv/secret.txt", b"s")
    w("ui/index.html", b"<html>ui</html>")
    w("w/old.txt", b"old")
    w("w/keep/k.txt", b"k")
    os.makedirs(os.path.join(d, "lim"), exist_ok=True)
    t = 1700000000
    for dp, dns, fns in os.walk(d):
        for n in fns + dns:
            os.utime(os.path.join(dp, n), (t, t))


CONF = """[global]
  p: {port}
  i: 127.0.0.1
  name: Diff
  wram  # the fixture lives on tmpfs; upstream would otherwise drop write access
  e2ds
  shr: /shr
[accounts]
  alice: alicepw
  boss: bosspw
[groups]
  admin: boss
[/]
  {d}/pub
  accs:
    rwmd: alice
    A: @admin
[/priv]
  {d}/priv
  accs:
    A: @admin
[/ui]
  {d}/ui
  accs:
    h: *
[/w]
  {d}/w
  accs:
    rwmd: alice
[/lim]
  {d}/lim
  accs:
    rw: alice
  flags:
    sz: 0-10
    maxn: 2,600
"""

# (label, url, compare-mode)
CASES = [
    ("ls root alice", "/?ls&pw=alicepw", "ls"),
    ("ls root boss dots", "/?ls&dots&pw=bosspw", "ls"),
    ("ls sub", "/sub/?ls&pw=alicepw", "ls"),
    ("ls sub no slash", "/sub?ls&pw=alicepw", "ls"),
    ("tree", "/sub/deeper/?tree=&pw=alicepw", "json"),
    ("file", "/a%20b.txt?pw=alicepw", "body"),
    ("file pct", "/100%25.txt?pw=alicepw", "body"),
    ("file utf8", "/%C3%BCn%C3%AF.txt?pw=alicepw", "body"),
    ("file query chars", "/q%3Fx%26y.txt?pw=alicepw", "body"),
    ("range", "/sub/deeper/d.bin?pw=alicepw", "body", {"Range": "bytes=10-19"}),
    ("suffix range", "/sub/deeper/d.bin?pw=alicepw", "body", {"Range": "bytes=-7"}),
    ("dl", "/sub/c.md?dl&pw=alicepw", "status"),
    ("missing", "/nope.txt?pw=alicepw", "status"),
    ("ui index", "/ui/", "body"),
    ("priv as alice", "/priv/secret.txt?pw=alicepw", "status"),
    ("priv as boss", "/priv/secret.txt?pw=bosspw", "body"),
    ("dotfile as alice", "/.hidden?pw=alicepw", "status"),
    ("anon ls", "/?ls", "status"),
    ("wrong pw ls", "/?ls&pw=nope", "status"),
]

# POST ?srch cases: (label, query, user password). Hits are compared as (rp, sz, ts).
SEARCHES = [
    ("srch txt", 'name like "*.txt"', "alicepw"),
    ("srch scoped", '( path = "sub" or path like "sub/*" ) and ( name like "*" )', "alicepw"),
    ("srch size", "size > 0.001", "alicepw"),
    ("srch admin dots", 'name like "*h*"', "bosspw"),
    ("srch not", 'not name like "*.txt" and size < 1', "alicepw"),
]

# Differences we chose (label -> why). Statuses for these cases are not compared.
EXPECTED = {
    "anon ls": "anonymous refusals are uniformly 401 (SECURITY.md §2)",
    "wrong pw ls": "a wrong explicit password is 401, not a silent anonymous view (SECURITY.md §6)",
    "priv as alice": "a hidden volume is 404 for signed-in users (SECURITY.md §2)",
    "dotfile as alice": "a dotfile by name needs `.` too, not only in listings (SECURITY.md §2)",
}


def fetch(port, url, headers=None):
    req = urllib.request.Request("http://127.0.0.1:%d%s" % (port, url), headers=headers or {})
    req.add_header("Accept", "application/json" if "ls" in url or "tree" in url else "*/*")
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            return r.status, dict(r.headers), r.read()
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers), e.read()


def search(port, q, pw):
    body = json.dumps({"q": q, "n": 100}).encode()
    req = urllib.request.Request(
        "http://127.0.0.1:%d/?srch&pw=%s" % (port, pw), data=body,
        headers={"Content-Type": "application/json", "Accept": "application/json"},
    )
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            j = json.loads(r.read())
            return r.status, sorted((h["rp"], h["sz"], h["ts"]) for h in j["hits"])
    except urllib.error.HTTPError as e:
        return e.code, e.read()[:200]


def chunk_size(size):
    """upstream up2k_chunksize."""
    cs, step = 1024 * 1024, 512 * 1024
    while True:
        for mul in (1, 2):
            nchunks = -(-size // cs)
            if nchunks <= 256 or (cs >= 32 * 1024 * 1024 and nchunks <= 4096):
                return cs
            cs += step
            step *= mul


def chunk_hashes(data):
    cs = chunk_size(len(data))
    return [
        base64.urlsafe_b64encode(hashlib.sha512(data[i : i + cs]).digest()[:33]).decode()
        for i in range(0, max(len(data), 1), cs)
    ][: -(-len(data) // cs)]


def post(port, url, body, headers):
    req = urllib.request.Request("http://127.0.0.1:%d%s" % (port, url), data=body, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


def up2k(port, folder, name, data, pw, lmod=1700000000):
    """Handshake, then every chunk the server asks for. Returns (handshake reply, chunk statuses)."""
    hs = {"name": name, "size": len(data), "lmod": lmod, "hash": chunk_hashes(data)}
    url = "%s?pw=%s" % (folder, pw)
    st, body = post(port, url, json.dumps(hs).encode(), {"Content-Type": "text/plain;charset=UTF-8"})
    if st != 200:
        return (st, body[:200].decode("utf-8", "replace")), []
    r = json.loads(body)
    cs = chunk_size(len(data))
    order = chunk_hashes(data)
    stats = []
    for h in r["hash"]:
        i = order.index(h)
        hdr = {"X-Up2k-Hash": h, "X-Up2k-Wark": r["wark"], "Content-Type": "application/octet-stream"}
        stats.append(post(port, r["purl"] + "?pw=" + pw, data[i * cs : (i + 1) * cs], hdr)[0])
    return (st, r), stats


def up2k_cases(pu, pr):
    """The same up2k session against both servers; returns the number of unexpected differences."""
    bad = 0
    blob = bytes((i * 7) % 251 for i in range(3 * 1024 * 1024 + 5))

    def cmp(label, a, b):
        nonlocal bad
        if a == b:
            print("same      %-20s %s" % (label, json.dumps(a)[:80]))
        else:
            bad += 1
            print("DIFF      %-20s\n          up=%s\n          rs=%s" % (label, a, b))

    res = {}
    for name, port in (("up", pu), ("rs", pr)):
        (st, r), stats = up2k(port, "/u2/", "blob.bin", blob, "alicepw")
        dl = fetch(port, "/u2/blob.bin?pw=alicepw")
        (st2, r2), stats2 = up2k(port, "/u2/", "copy.bin", blob, "alicepw")
        (st3, r3), _ = up2k(port, "/u2/", "blob.bin", blob[:-1] + b"x", "alicepw")
        (st4, r4), _ = up2k(port, "/u2/", "e.txt", b"", "alicepw")
        res[name] = {
            "handshake": (st, sorted(r) if isinstance(r, dict) else r),
            "wark": r.get("wark") if isinstance(r, dict) else None,
            "need": len(r["hash"]) if isinstance(r, dict) else None,
            "sprs": r.get("sprs") if isinstance(r, dict) else None,
            "chunks": stats,
            "roundtrip": dl[0] == 200 and dl[2] == blob,
            "dedup": (st2, len(r2["hash"]) if isinstance(r2, dict) else r2, stats2),
            # the name is taken by other content: both put it under another name
            "collision": (st3, isinstance(r3, dict) and r3["name"] != "blob.bin"),
            "empty": (st4, len(r4["hash"]) if isinstance(r4, dict) else r4),
        }
    for k in res["up"]:
        cmp("up2k " + k, res["up"][k], res["rs"][k])
    return bad


def request(port, method, url, body=None, headers=None):
    """Any method; returns (status, headers, body) without raising on 4xx/5xx."""
    req = urllib.request.Request(
        "http://127.0.0.1:%d%s" % (port, url), data=body, headers=headers or {}, method=method
    )
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            return r.status, dict(r.headers), r.read()
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers), e.read()


def multipart(fields, files=()):
    """multipart/form-data body (fields: (name, value); files: (name, filename, bytes))."""
    b = "----cprdiff%d" % os.getpid()
    out = []
    for k, v in fields:
        out.append(b'--%s\r\nContent-Disposition: form-data; name="%s"\r\n\r\n%s\r\n'
                   % (b.encode(), k.encode(), v.encode()))
    for k, fn, data in files:
        out.append(b'--%s\r\nContent-Disposition: form-data; name="%s"; filename="%s"\r\n'
                   b"Content-Type: application/octet-stream\r\n\r\n%s\r\n"
                   % (b.encode(), k.encode(), fn.encode(), data))
    out.append(b"--%s--\r\n" % b.encode())
    return b"".join(out), {"Content-Type": "multipart/form-data; boundary=" + b}


# Collision names differ on purpose (API-COMPAT up2k row): upstream `<name>-<time>.<µs>-<tag>.<ext>`,
# ours `<stem>-<time>-<tag><ext>`. Both normalise to `<name>~`.
COLLISION_UP = re.compile(r"^(.+)-\d{9,}\.\d+-[A-Za-z0-9_-]+(\.[^.]*)?$")
COLLISION_RS = re.compile(r"^(.+)-\d{9,}-[0-9a-f]+(\.[^./]*)?$")


def uncollide(p):
    head, n = os.path.split(p)
    m = COLLISION_UP.match(n)
    if m and "." in m[1] or (m and not m[2]):
        return os.path.join(head, m[1] + "~")
    m = COLLISION_RS.match(n)
    if m:
        return os.path.join(head, m[1] + (m[2] or "") + "~")
    return p


def snapshot(d):
    """The files under a volume as (path, size, sha1[:8]); the server's own state folders
    (`.hist`, upstream's `.PARTIAL` leftovers) are not content and are skipped."""
    out = []
    for dp, dns, fns in os.walk(d):
        dns[:] = sorted(n for n in dns if not n.startswith(".hist"))
        rel = os.path.relpath(dp, d)
        out.append((rel + "/", -1, ""))
        for n in fns:
            if n.endswith(".PARTIAL"):
                continue
            with open(os.path.join(dp, n), "rb") as f:
                data = f.read()
            out.append((uncollide(os.path.normpath(os.path.join(rel, n))), len(data), hashlib.sha1(data).hexdigest()[:8]))
    return sorted(out)


def zip_members(body):
    import io
    import zipfile
    with zipfile.ZipFile(io.BytesIO(body)) as z:
        return sorted((i.filename, z.read(i.filename)) for i in z.infolist() if not i.is_dir())


def tar_members(body):
    import io
    import tarfile
    with tarfile.open(fileobj=io.BytesIO(body)) as t:
        return sorted((m.name, t.extractfile(m).read()) for m in t.getmembers() if m.isfile())


SEEN_EXPECTED = [0]  # how many EXPECTED lines were printed, for the summary


def expected(line):
    SEEN_EXPECTED[0] += 1
    print(line)


def compare(label, a, b, why=None):
    """Print one comparison line; returns 1 for an unexpected difference."""
    if why:
        expected("EXPECTED  %-20s up=%s rs=%s  (%s)" % (label, str(a)[:60], str(b)[:60], why))
        return 0
    if a == b:
        print("same      %-20s %s" % (label, str(a)[:70]))
        return 0
    print("DIFF      %-20s\n          up=%s\n          rs=%s" % (label, str(a)[:400], str(b)[:400]))
    return 1


def extra_read_cases(pu, pr):
    """Conditional requests, archives and the text listing formats."""
    bad = 0
    res = {}
    for name, port in (("up", pu), ("rs", pr)):
        url = "/sub/c.md?pw=alicepw"
        st, h, _ = fetch(port, url)
        lm, et = hget(h, "last-modified"), hget(h, "etag")
        r = {
            "304 ims": fetch(port, url, {"If-Modified-Since": lm})[0] if lm else "no last-modified",
            "304 inm": fetch(port, url, {"If-None-Match": et})[0] if et else 304,  # upstream sends no ETag
            "ims old": fetch(port, url, {"If-Modified-Since": "Mon, 01 Jan 2001 00:00:00 GMT"})[0],
        }
        st, _, body = fetch(port, "/sub/?zip&pw=alicepw")
        r["zip"] = (st, zip_members(body) if st == 200 else None)
        st, _, body = fetch(port, "/sub/?tar&pw=alicepw")
        r["tar"] = (st, tar_members(body) if st == 200 else None)
        # (no-access folder: 404 vs upstream's 403 is SECURITY §2; only success is compared)
        r["zip no r"] = fetch(port, "/priv/?zip&pw=alicepw")[0] in (403, 404)
        # text listings, byte for byte except the server-info line (upstream adds free space)
        for label, url, hdr in (
            ("ls=t", "/sub/?ls=t&pw=alicepw", None),
            ("ls=txt root", "/?ls=txt&pw=alicepw", None),
            ("ls=v", "/sub/?ls=v&pw=alicepw", None),
            ("curl folder", "/sub/?pw=alicepw", {"User-Agent": "curl/8.9.1", "Accept": "*/*"}),
            ("ls=t anon", "/sub/?ls=t", None),
        ):
            st, h, body = fetch(port, url, hdr)
            ct = (hget(h, "content-type") or "").replace(" ", "").lower()
            body = re.sub(rb"(?m)^# srvinf: .*$", b"# srvinf: -", body)
            if label == "ls=txt root":
                # mount points of other volumes: upstream lists them last, with the folder
                # inode's st_size and its own state-folder second; we sort them in and give the
                # volume's content size (API-COMPAT folder-sizes row). Folder lines: name only.
                body = b"\n".join(sorted(re.sub(rb"^\S+ \S+ +\S+  (.*/)$", rb"- - \1", ln)
                                          for ln in body.split(b"\n")))
            if st != 200:
                body = None  # error bodies: our JSON for API clients vs upstream's HTML page
            r[label] = (st, ct if st == 200 else None, body)
        res[name] = r
    for k in res["up"]:
        bad += compare(k, res["up"][k], res["rs"][k])
    return bad


AUTH = {"Authorization": "Basic " + base64.b64encode(b"alice:alicepw").decode()}

# The write sequence, run step by step against both; after each step the status and the
# volume's files on disk are compared. (label, method, url, body|callable, headers)
def write_steps():
    mp = lambda *a, **k: multipart(*a, **k)
    return [
        ("put new", "PUT", "/w/put.txt?pw=alicepw", b"hello", {}),
        ("put same name", "PUT", "/w/put.txt?pw=alicepw", b"other", {}),
        ("bput", "POST", "/w/?pw=alicepw", mp([("act", "bput")], [("f", "b.txt", b"bee")]), None),
        ("bput two", "POST", "/w/?pw=alicepw",
         mp([("act", "bput")], [("f", "x.txt", b"x"), ("f", "y.txt", b"yy")]), None),
        ("mkdir", "POST", "/w/?pw=alicepw", mp([("act", "mkdir"), ("name", "nd")]), None),
        ("mkdir exists", "POST", "/w/?pw=alicepw", mp([("act", "mkdir"), ("name", "nd")]), None),
        ("mkdir dotdot", "POST", "/w/keep/?pw=alicepw", mp([("act", "mkdir"), ("name", "../../esc")]), None),
        ("new_md", "POST", "/w/?pw=alicepw", mp([("act", "new_md"), ("name", "note")]), None),
        ("mv", "POST", "/w/old.txt?move=/w/nd/moved.txt&pw=alicepw", b"", {}),
        ("mv missing", "POST", "/w/nope.txt?move=/w/nd/n.txt&pw=alicepw", b"", {}),
        ("mv to other vol", "POST", "/w/b.txt?move=/sub/b.txt&pw=alicepw", b"", {}),
        ("cp", "POST", "/w/put.txt?copy=/w/nd/p2.txt&pw=alicepw", b"", {}),
        ("cp folder", "POST", "/w/keep/?copy=/w/keep2/&pw=alicepw", b"", {}),
        ("rm", "POST", "/w/x.txt?delete&pw=alicepw", b"", {}),
        ("rm list", "POST", "/w/?delete&pw=alicepw", json.dumps(["/w/y.txt"]).encode(),
         {"Content-Type": "application/json"}),
        ("rm missing", "POST", "/w/nope.txt?delete&pw=alicepw", b"", {}),
        ("dav mkcol", "MKCOL", "/w/dav/", None, AUTH),
        ("dav mkcol again", "MKCOL", "/w/dav/", None, AUTH),
        ("dav mkcol noparent", "MKCOL", "/w/a/b/", None, AUTH),
        ("dav put", "PUT", "/w/dav/d.txt", b"dav!", AUTH),
        ("dav copy", "COPY", "/w/dav/d.txt", None, dict(AUTH, Destination="/w/dav/e.txt")),
        ("dav move", "MOVE", "/w/dav/e.txt", None, dict(AUTH, Destination="/w/dav/f.txt")),
        ("dav move exists", "MOVE", "/w/dav/f.txt", None,
         dict(AUTH, Destination="/w/dav/d.txt", Overwrite="F")),
        ("dav delete", "DELETE", "/w/dav/f.txt", None, AUTH),
        ("dav delete gone", "DELETE", "/w/dav/f.txt", None, AUTH),
        ("lim too big", "PUT", "/lim/big.txt?pw=alicepw", b"x" * 11, {}),
        ("lim ok 1", "PUT", "/lim/a.txt?pw=alicepw", b"a", {}),
        ("lim ok 2", "PUT", "/lim/b.txt?pw=alicepw", b"b", {}),
        ("lim third", "PUT", "/lim/c.txt?pw=alicepw", b"c", {}),
    ]


# Write steps whose difference is chosen (label -> why); their status is not compared but the
# files on disk still are.
WRITE_EXPECTED = {
    "mkdir dotdot": "`..` in a new folder name is a 400; upstream clamps it and makes the folder"
                    " in whatever volume the path lands in (here the root volume)",
    "new_md": "201 + Location, no 3xx (API-COMPAT new_md row)",
    "mv missing": "a missing source is 404; upstream answers 500",
    "dav move exists": "Overwrite: F onto an existing target is 412 (RFC 4918 §10.6); upstream 400",
    "dav delete": "204 No Content (RFC 4918 §9.6 allows either); upstream 200",
    "share overgrant": "an unknown permission name is a 400; upstream drops it silently and creates"
                       " the share (API-COMPAT ?share row)",
}


def propfind(port, url):
    st, _, body = request(port, "PROPFIND", url, None, dict(AUTH, Depth="1"))
    if st != 207:
        return st, None
    import xml.etree.ElementTree as ET
    out = []
    for r in ET.fromstring(body).iter("{DAV:}response"):
        href = r.findtext("{DAV:}href")
        ln = r.findtext(".//{DAV:}getcontentlength")
        coll = r.find(".//{DAV:}collection") is not None
        out.append((urllib.parse.unquote(href).rstrip("/"), ln, coll))
    return st, sorted(out)


def write_cases(pu, pr, tmp):
    bad = 0
    for label, method, url, body, hdr in write_steps():
        if isinstance(body, tuple):  # multipart: (body, headers)
            body, hdr = body
        a = request(pu, method, url, body, hdr)[0]
        b = request(pr, method, url, body, hdr)[0]
        sa = snapshot(os.path.join(tmp, "up", url.split("/")[1]))
        sb = snapshot(os.path.join(tmp, "rs", url.split("/")[1]))
        bad += compare(label, a, b, WRITE_EXPECTED.get(label))
        if sa != sb:
            bad += 1
            only_a = [x for x in sa if x not in sb]
            only_b = [x for x in sb if x not in sa]
            print("DIFF      %-20s files\n          up only=%s\n          rs only=%s" % (label, only_a, only_b))
    # nothing may have escaped the volume
    for name in ("up", "rs"):
        if os.path.exists(os.path.join(tmp, name, "esc")):
            bad += 1
            print("DIFF      mkdir escaped the volume on %s" % name)
    bad += compare("dav propfind", propfind(pu, "/w/dav/"), propfind(pr, "/w/dav/"))
    lk = b'<?xml version="1.0"?><D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope>' \
         b'<D:locktype><D:write/></D:locktype><D:owner>diff</D:owner></D:lockinfo>'
    la = request(pu, "LOCK", "/w/dav/d.txt", lk, dict(AUTH, Timeout="Second-60"))
    lb = request(pr, "LOCK", "/w/dav/d.txt", lk, dict(AUTH, Timeout="Second-60"))
    bad += compare("dav lock", (la[0], bool(hget(la[1], "lock-token"))), (lb[0], bool(hget(lb[1], "lock-token"))))

    def ups(port):
        st, _, body = fetch(port, "/w/?ups&pw=alicepw")
        if st != 200:
            return st
        return st, sorted((uncollide(urllib.parse.unquote(f["vp"])), f["sz"]) for f in json.loads(body)["f"])

    bad += compare("ups", ups(pu), ups(pr))

    def ru(port, pw):
        st, _, body = fetch(port, "/?ru&j" + ("&pw=" + pw if pw else ""))
        if st != 200:
            return st
        j = json.loads(body)
        rows = sorted((uncollide(urllib.parse.unquote(u["vp"])), u["sz"], u["ip"], u["un"], u["at"] > 0)
                      for u in j["ups"])
        return st, j["filter"], rows

    for label, pw in (("ru admin", "alicepw"), ("ru anon", None)):
        bad += compare(label, ru(pu, pw), ru(pr, pw))
    bad += share_cases(pu, pr)
    return bad


def share_cases(pu, pr):
    """Create the same shares on both, then read through them."""
    def run(port):
        def mk(k, vp, perms, pw=""):
            body = json.dumps({"k": k, "vp": vp, "pw": pw, "exp": "60", "perms": perms}).encode()
            st, _, b = request(port, "POST", "/?share&pw=alicepw", body, {"Content-Type": "application/json"})
            # the reply is the share's URL, which carries the host: compare only its path
            url = b.decode().strip().removeprefix("created share: ")
            return st, urllib.parse.urlsplit(url).path if st == 201 else None

        r = {
            "share folder": mk("dirkey", ["/sub/"], ["read"]),
            "share file": mk("filekey", ["/a b.txt"], ["read", "get"]),
            "share pw": mk("pwkey", ["/sub/"], ["read"], pw="sharepw"),
            "share taken": mk("dirkey", ["/sub/"], ["read"])[0],
            "share bad key": mk("bad/key", ["/sub/"], ["read"])[0],
            "share no perms": mk("noperm", ["/sub/"], [])[0],
            "share overgrant": mk("over", ["/sub/"], ["read", "admin"])[0],
            "share missing": mk("gone", ["/nope.txt"], ["read"])[0],
        }
        st, _, b = fetch(port, "/shr/dirkey/?ls")
        r["shr ls"] = (st, norm_ls(b)["files"] if st == 200 else None)
        r["shr file"] = fetch(port, "/shr/dirkey/c.md")[:3:2]
        r["shr deep"] = fetch(port, "/shr/dirkey/deeper/d.bin")[0]
        r["shr escape"] = fetch(port, "/shr/dirkey/../a%20b.txt")[0]
        r["shr escape enc"] = fetch(port, "/shr/dirkey/%2e%2e/a%20b.txt")[0]
        r["shr one file"] = fetch(port, "/shr/filekey/a%20b.txt")[:3:2]
        r["shr pw none"] = fetch(port, "/shr/pwkey/c.md")[0] in (401, 403)
        r["shr pw ok"] = fetch(port, "/shr/pwkey/c.md?pw=sharepw")[:3:2]
        r["shr unknown"] = fetch(port, "/shr/nokey/c.md")[0]
        return r

    a, b = run(pu), run(pr)
    return sum(compare(k, a[k], b[k], WRITE_EXPECTED.get(k)) for k in a)


def hget(h, k):
    """Header lookup ignoring case (hyper sends lowercase names, upstream Title-Case)."""
    return next((v for n, v in h.items() if n.lower() == k), None)


def norm_ls(body):
    j = json.loads(body)
    out = {"perms": sorted(j.get("perms", [])), "acct": j.get("acct")}
    for k in ("dirs", "files"):
        # upstream drops name/dt from ?ls JSON; we add them (API-COMPAT). Compare the rest.
        out[k] = sorted(
            # A folder's ts is left out: each server writes its state folder into the volume
            # roots at its own second. Files keep theirs (the fixture pins them).
            (e["href"], e["sz"] if k == "files" else 0, e["ext"], e["ts"] if k == "files" else 0)
            for e in j.get(k, [])
        )
    return out


def wait_up(port, proc, name):
    for _ in range(100):
        if proc.poll() is not None:
            sys.exit("%s exited early (code %s)" % (name, proc.returncode))
        try:
            socket.create_connection(("127.0.0.1", port), timeout=0.2).close()
            return
        except OSError:
            time.sleep(0.1)
    sys.exit("%s did not start" % name)


def main():
    tmp = tempfile.mkdtemp(prefix="fp-diff-")
    procs = []
    try:
        pu, pr = free_port(), free_port()
        # One tree per server: the write cases change it, and each side must see only its own.
        for name, port in (("up", pu), ("rs", pr)):
            make_tree(os.path.join(tmp, name))
            with open(os.path.join(tmp, name + ".conf"), "w") as f:
                f.write(CONF.format(port=port, d=os.path.join(tmp, name)))
        env = dict(os.environ, XDG_CONFIG_HOME=os.path.join(tmp, "xdg"), PYTHONDONTWRITEBYTECODE="1")
        print("== starting upstream on :%d and fileparty on :%d" % (pu, pr), flush=True)
        log_up = open(os.path.join(tmp, "up.log"), "w")
        log_rs = open(os.path.join(tmp, "rs.log"), "w")
        up = subprocess.Popen(
            [sys.executable, "-m", "copyparty", "-c", os.path.join(tmp, "up.conf"), "-q"],
            cwd=upstream_src(), env=env, stdout=log_up, stderr=subprocess.STDOUT,
        )
        rs = subprocess.Popen([BIN, "-c", os.path.join(tmp, "rs.conf")], env=env, stdout=log_rs, stderr=subprocess.STDOUT)
        procs = [up, rs]
        wait_up(pu, up, "upstream")
        wait_up(pr, rs, "fileparty")

        bad = 0
        for case in CASES:
            label, url, mode = case[:3]
            hdr = case[3] if len(case) > 3 else None
            su, hu, bu = fetch(pu, url, hdr)
            sr, hr, br = fetch(pr, url, hdr)
            if label in EXPECTED:
                expected("EXPECTED  %-20s up=%d rs=%d  (%s)" % (label, su, sr, EXPECTED[label]))
                continue
            diffs = []
            if su != sr:
                diffs.append("status up=%d rs=%d" % (su, sr))
            elif mode == "ls" and su == 200:
                a, b = norm_ls(bu), norm_ls(br)
                if a != b:
                    diffs.append("ls up=%s\n          rs=%s" % (json.dumps(a), json.dumps(b)))
            elif mode == "json" and su == 200:
                if json.loads(bu) != json.loads(br):
                    diffs.append("json up=%s rs=%s" % (bu[:300], br[:300]))
            elif mode == "body" and su in (200, 206):
                if bu != br:
                    diffs.append("body up=%r rs=%r" % (bu[:80], br[:80]))
                cr = (hget(hu, "content-range"), hget(hr, "content-range"))
                if cr[0] != cr[1]:
                    diffs.append("content-range up=%s rs=%s" % cr)
            if diffs:
                bad += 1
                print("DIFF      %-20s %s\n          %s" % (label, url, "\n          ".join(diffs)))
            else:
                print("same      %-20s %d" % (label, su))
        # Both index in the background: wait until each finds the files.
        for port in (pu, pr):
            for _ in range(100):
                st, hits = search(port, SEARCHES[0][1], "alicepw")
                if st == 200 and hits:
                    break
                time.sleep(0.1)
        for label, q, pw in SEARCHES:
            a, b = search(pu, q, pw), search(pr, q, pw)
            if a == b:
                print("same      %-20s %d hits" % (label, len(a[1]) if a[0] == 200 else -1))
            else:
                bad += 1
                print("DIFF      %-20s %s\n          up=%s\n          rs=%s" % (label, q, a, b))
        bad += up2k_cases(pu, pr)
        bad += extra_read_cases(pu, pr)
        bad += write_cases(pu, pr, tmp)
        print("== %d unexpected difference(s), %d expected" % (bad, SEEN_EXPECTED[0]))
        return 1 if bad else 0
    finally:
        for p in procs:
            p.terminate()
        for p in procs:
            try:
                p.wait(5)
            except subprocess.TimeoutExpired:
                p.kill()
        if os.environ.get("KEEP"):
            print("kept", tmp)
        else:
            shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())

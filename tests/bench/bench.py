#!/usr/bin/env python3
"""Benchmark: upstream copyparty (a local checkout: $COPYPARTY_SRC, default local/upstream-copyparty/copyparty) vs fileparty on the same data and config,
one server at a time, both with their access logs off. The measures (docs/PERFORMANCE.md):

  index    time from start to idle on a fresh index (e2ds: scan + hash every file); during that window
           a client keeps doing small up2k uploads into the volume being indexed, and the same uploads
           are timed again once idle (the user's top pain point: indexing must not block uploads)
  ls       ?ls of a 10k-entry folder (anonymous, and with ?pw= to show the cost of auth)
  dl       1 GiB download with curl (MB/s), and random 1 MiB Range requests
  up       one 1 GiB up2k upload (4 parallel chunk posters, as the web client) and many small files
  zip      zip/tar of the small-file tree, streamed to /dev/null (MB/s)
  search   name searches over the index
  mixed    N parallel clients mixing ls / small GET / search for a fixed time
  res      peak RSS, CPU seconds, threads, open fds of the server process

"Idle" = the server process (and waited children) used < 5 % of one core for 2 s: the same rule
for both, without hooks into either. The data is cached in local/bench/data (git-ignored) and
read once before each server so both start with a warm page cache. Results: a Markdown table on
stdout and local/bench/results-<time>.json.

usage: tests/bench/bench.py [--quick] [--only up,rs] [--bin target/release/fileparty]
Stdlib + curl only.
"""

import argparse
import base64
import hashlib
import http.client
import json
import os
import random
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import threading
import time
import urllib.parse

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))


def upstream_src():
    """Upstream copyparty's source (not part of this repository): $COPYPARTY_SRC, or the
    git-ignored local/upstream-copyparty/copyparty. Missing: stop and say how to get it."""
    p = os.environ.get("COPYPARTY_SRC") or os.path.join(ROOT, "local", "upstream-copyparty", "copyparty")
    if not os.path.isfile(os.path.join(p, "copyparty", "__main__.py")):
        sys.exit("upstream copyparty not found at %s: git clone https://github.com/9001/copyparty "
                 "there (or set COPYPARTY_SRC)" % p)
    return p
# Where the upload volume lives: RAM (/dev/shm) when it has room, so the upload numbers measure
# the servers and not the disk (this machine's /home writes ~20-25 MB/s, below both servers).
UP_ROOT = None


def pick_up_root(need):
    try:
        st = os.statvfs("/dev/shm")
        if st.f_bavail * st.f_frsize > need * 1.5:
            return "/dev/shm/fp-bench"
    except OSError:
        pass
    return None


OUT = os.path.join(ROOT, "local", "bench")
TICK = os.sysconf("SC_CLK_TCK")

CONF = """[global]
  p: {port}{wram}
  i: 127.0.0.1
  name: Bench
  e2ds
  hist: {hist}
[accounts]
  alice: alicepw
[/]
  {data}/tree
  accs:
    r: *
    rwmd: alice
[/big]
  {data}/big
  accs:
    r: *
[/many]
  {data}/many
  accs:
    r: *
[/u]
  {up}
  accs:
    rwmd: alice
"""


class Size:
    """Data sizes; --quick shrinks everything so a smoke run takes a minute."""

    def __init__(self, quick):
        self.big = (64 if quick else 1024) << 20  # the download file and the big upload
        self.tree_dirs, self.tree_files, self.tree_fsz = (20, 50, 32 << 10) if quick else (200, 200, 32 << 10)
        self.many = 2000 if quick else 10000
        self.small_ups = 200 if quick else 2000
        self.reps = 10 if quick else 50
        self.mixed_secs = 5 if quick else 20
        self.mixed_clients = 16 if quick else 50


# ---------------------------------------------------------------- data

def make_data(d, sz):
    """Create the fixture once; a stamp file records the sizes it was made with."""
    stamp = os.path.join(d, "stamp.json")
    want = {"big": sz.big, "tree": [sz.tree_dirs, sz.tree_files, sz.tree_fsz], "many": sz.many}
    if os.path.exists(stamp) and json.load(open(stamp)) == want:
        log("data: reusing %s" % d)
        return
    log("data: creating in %s (%s)" % (d, want))
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(os.path.join(d, "big"))
    with open(os.path.join(d, "big", "big.bin"), "wb") as f:
        for _ in range(sz.big >> 20):
            f.write(os.urandom(1 << 20))
    for i in range(sz.tree_dirs):
        p = os.path.join(d, "tree", "d%03d" % i)
        os.makedirs(p)
        for j in range(sz.tree_files):
            with open(os.path.join(p, "f%04d-%d.dat" % (j, i)), "wb") as f:
                f.write(os.urandom(sz.tree_fsz))
    p = os.path.join(d, "many")
    os.makedirs(p)
    for j in range(sz.many):
        with open(os.path.join(p, "entry-%05d.txt" % j), "wb") as f:
            f.write(b"x" * (j % 200))
    json.dump(want, open(stamp, "w"))


def warm(d):
    """Read every file once so each server starts with the same (warm) page cache."""
    n = 0
    for dp, _, fns in os.walk(d):
        for fn in fns:
            with open(os.path.join(dp, fn), "rb") as f:
                while f.read(1 << 20):
                    pass
            n += 1
    return n


# ---------------------------------------------------------------- servers

def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Server:
    def __init__(self, kind, binary, data, work):
        self.kind, self.port = kind, free_port()
        self.hist = os.path.join(work, "hist-" + kind)
        self.up = os.path.join(UP_ROOT or work, "u-" + kind)
        for p in (self.hist, self.up):
            shutil.rmtree(p, ignore_errors=True)
            os.makedirs(p)
        conf = os.path.join(work, kind + ".conf")
        with open(conf, "w") as f:
            # upstream refuses writes to RAM-backed volumes without `wram`
            wram = "\n  wram" if UP_ROOT else ""
            f.write(CONF.format(port=self.port, hist=self.hist, data=data, up=self.up, wram=wram))
        env = dict(os.environ, XDG_CONFIG_HOME=os.path.join(work, "xdg-" + kind),
                   PYTHONDONTWRITEBYTECODE="1", RUST_LOG="warn")
        self.logf = open(os.path.join(work, kind + ".log"), "w")
        if kind == "up":
            cmd = [sys.executable, "-m", "copyparty", "-c", conf, "-q"]
            cwd = upstream_src()
        else:
            cmd, cwd = [binary, "-c", conf], ROOT
        self.t0 = time.monotonic()
        self.proc = subprocess.Popen(cmd, cwd=cwd, env=env, stdout=self.logf, stderr=subprocess.STDOUT)
        for _ in range(300):
            if self.proc.poll() is not None:
                sys.exit("%s exited early (code %s), see %s" % (kind, self.proc.returncode, self.logf.name))
            try:
                socket.create_connection(("127.0.0.1", self.port), timeout=0.2).close()
                break
            except OSError:
                time.sleep(0.05)
        else:
            sys.exit("%s did not start" % kind)
        self.listening = time.monotonic() - self.t0

    def cpu(self):
        """CPU seconds of the process plus its waited children (utime stime cutime cstime)."""
        with open("/proc/%d/stat" % self.proc.pid) as f:
            fields = f.read().rsplit(")", 1)[1].split()
        return sum(int(x) for x in fields[11:15]) / TICK

    def status(self, key):
        with open("/proc/%d/status" % self.proc.pid) as f:
            for ln in f:
                if ln.startswith(key + ":"):
                    return ln.split()[1]
        return None

    def resources(self):
        return {
            "peak_rss_mib": round(int(self.status("VmHWM")) / 1024, 1),
            "rss_mib": round(int(self.status("VmRSS")) / 1024, 1),
            "cpu_s": round(self.cpu(), 1),
            "threads": int(self.status("Threads")),
            "fds": len(os.listdir("/proc/%d/fd" % self.proc.pid)),
        }

    def wait_idle(self, limit=1800, quiet=2.0, frac=0.05, busy=0.5, grace=15.0):
        """Seconds since start until the CPU rule says idle: below `frac` of a core for `quiet`
        seconds, after having been busy (`busy` of a core over a second) at least once.
        Upstream starts its index a couple of seconds after it listens; a quiet window before
        any work began is not "done". A server busy for none of the first `grace` seconds had
        nothing to index."""
        win, seen_busy = [], False
        while time.monotonic() - self.t0 < limit:
            win.append((time.monotonic(), self.cpu()))
            win = [w for w in win if w[0] >= win[-1][0] - quiet]
            recent = [w for w in win if w[0] >= win[-1][0] - 1.0]
            if recent[-1][0] - recent[0][0] >= 0.9:
                if (recent[-1][1] - recent[0][1]) / (recent[-1][0] - recent[0][0]) >= busy:
                    seen_busy = True
            ready = seen_busy or time.monotonic() - self.t0 >= grace
            if ready and win[-1][0] - win[0][0] >= quiet * 0.9:
                used = (win[-1][1] - win[0][1]) / (win[-1][0] - win[0][0])
                if used < frac:
                    return win[0][0] - self.t0
            time.sleep(0.2)
        raise RuntimeError("%s never went idle" % self.kind)

    def stop(self):
        self.proc.send_signal(signal.SIGINT)
        try:
            self.proc.wait(20)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()
        self.logf.close()


# ---------------------------------------------------------------- client

class Client:
    """One keep-alive connection; reconnects once on a dropped connection."""

    def __init__(self, port):
        self.port = port
        self.c = http.client.HTTPConnection("127.0.0.1", port, timeout=120)

    def req(self, method, url, body=None, headers=None):
        for attempt in (0, 1):
            try:
                self.c.request(method, url, body=body, headers=headers or {})
                r = self.c.getresponse()
                return r.status, r.read()
            except (http.client.HTTPException, OSError):
                self.c.close()
                self.c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=120)
                if attempt:
                    raise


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


def b64h(data):
    return base64.urlsafe_b64encode(hashlib.sha512(data).digest()[:33]).decode()


def chunk_hashes(size, read):
    cs = chunk_size(size)
    return [b64h(read(o, min(cs, size - o))) for o in range(0, max(size, 1), cs)][: -(-size // cs) or 1]


def up2k(clients, folder, name, size, read, lmod=1700000000, hashes=None):
    """A full up2k upload as the web client does it: handshake, chunks (spread over the given
    connections), confirming handshake. `read(off, n)` gives the file's bytes. Pass `hashes`
    (from `chunk_hashes`) to keep the client's own hashing out of a timing: the web client
    hashes while it uploads, this one would do it all before the first request."""
    cs = chunk_size(size)
    if hashes is None:
        hashes = chunk_hashes(size, read)
    hs = json.dumps({"name": name, "size": size, "lmod": lmod, "hash": hashes}).encode()
    url = folder + "?pw=alicepw"
    ct = {"Content-Type": "text/plain;charset=UTF-8"}
    st, body = clients[0].req("POST", url, hs, ct)
    if st != 200:
        raise RuntimeError("handshake %s: %s" % (st, body[:200]))
    r = json.loads(body)
    todo = [hashes.index(h) for h in r["hash"]]
    purl = urllib.parse.quote(r["purl"]) + "?pw=alicepw"

    def post(cl, idx):
        for i in idx:
            off = i * cs
            hdr = {"X-Up2k-Hash": hashes[i], "X-Up2k-Wark": r["wark"],
                   "Content-Type": "application/octet-stream"}
            st, b = cl.req("POST", purl, read(off, min(cs, size - off)), hdr)
            if st != 200:
                raise RuntimeError("chunk %s: %s" % (st, b[:200]))

    if len(clients) == 1:
        post(clients[0], todo)
    else:
        ts = [threading.Thread(target=post, args=(cl, todo[k::len(clients)])) for k, cl in enumerate(clients)]
        [t.start() for t in ts]
        [t.join() for t in ts]
    st, body = clients[0].req("POST", url, hs, ct)
    if st != 200 or json.loads(body)["hash"]:
        raise RuntimeError("confirm %s: %s" % (st, body[:200]))


def small_upload(cl, folder, i, size=64 << 10):
    data = (b"%08d" % i) * (size // 8)
    t = time.monotonic()
    up2k([cl], folder, "s%06d.bin" % i, len(data), lambda o, n: data[o : o + n], lmod=1700000000 + i)
    return time.monotonic() - t


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(round(p / 100 * (len(xs) - 1))))] if xs else None


def lat(xs):
    """Latency summary in milliseconds."""
    if not xs:
        return {"n": 0}
    return {"n": len(xs), "p50_ms": round(pct(xs, 50) * 1e3, 2), "p99_ms": round(pct(xs, 99) * 1e3, 2),
            "max_ms": round(max(xs) * 1e3, 1)}


def timed(fn, reps):
    out = []
    for _ in range(reps):
        t = time.monotonic()
        fn()
        out.append(time.monotonic() - t)
    return out


def curl_rate(url, reps=3):
    """MB/s of curl downloading url to /dev/null (best of reps; fails loudly on a non-200)."""
    best = 0
    for _ in range(reps):
        o = subprocess.run(["curl", "-s", "-o", "/dev/null", "-w", "%{http_code} %{size_download} %{time_total}", url],
                           capture_output=True, text=True, check=True).stdout.split()
        if o[0] != "200":
            raise RuntimeError("curl %s → %s" % (url, o[0]))
        best = max(best, int(o[1]) / float(o[2]) / 1e6)
    return {"mb_s": round(best, 1), "bytes": int(o[1])}


# ---------------------------------------------------------------- the run

def run_one(kind, binary, data, work, sz):
    # A. the pure index time: a fresh index, no load
    log("== %s: warming the page cache (%d files)" % (kind, warm(data)))
    srv = Server(kind, binary, data, work)
    res = {"listening_s": round(srv.listening, 2)}
    idle = srv.wait_idle()
    res["index"] = {"to_idle_s": round(idle, 1), "cpu_s": round(srv.cpu(), 1),
                    "peak_rss_mib": srv.resources()["peak_rss_mib"]}
    srv.stop()
    log("%s: listening after %.2fs, index idle after %.1fs (no load)" % (kind, srv.listening, idle))

    # B. a fresh index again, with a user dropping small files (10/s) into the indexed volume
    log("== %s: warming the page cache (%d files)" % (kind, warm(data)))
    srv = Server(kind, binary, data, work)
    try:
        stop, during = threading.Event(), []

        def uploader():
            cl, i, due = Client(srv.port), 0, time.monotonic()
            while not stop.is_set():
                due = max(due + 0.1, time.monotonic())
                time.sleep(max(0, due - time.monotonic()))
                during.append((time.monotonic() - srv.t0, small_upload(cl, "/_up-%s/" % kind, i)))
                i += 1

        th = threading.Thread(target=uploader)
        th.start()
        idle_b = srv.wait_idle()
        stop.set()
        th.join()
        lats = [d for (at, d) in during if at <= idle_b]
        res["index"].update(to_idle_loaded_s=round(idle_b, 1), uploads_during=lat(lats))
        log("%s: idle after %.1fs with uploads; %d uploads during, p50 %s ms, max %s ms" % (
            kind, idle_b, len(lats), res["index"]["uploads_during"].get("p50_ms"),
            res["index"]["uploads_during"].get("max_ms")))
        cl = Client(srv.port)
        res["index"]["uploads_idle"] = lat([small_upload(cl, "/_up-%s/" % kind, 100000 + i) for i in range(sz.reps)])

        # 2. listings
        def ls(url):
            def f():
                st, b = cl.req("GET", url, headers={"Accept": "application/json"})
                assert st == 200 and len(json.loads(b)["files"]) == sz.many, (st, b[:100])
            return f
        res["ls_many"] = lat(timed(ls("/many/?ls"), sz.reps))
        res["ls_many_pw"] = lat(timed(ls("/many/?ls&pw=alicepw"), sz.reps))
        res["ls_small"] = lat(timed(lambda: cl.req("GET", "/d000/?ls", headers={"Accept": "application/json"}),
                                    sz.reps * 4))
        log("%s: ls %s" % (kind, res["ls_many"]))

        # 3. downloads
        base = "http://127.0.0.1:%d" % srv.port
        res["dl_big"] = curl_rate(base + "/big/big.bin")
        rng = random.Random(1)

        def ranged():
            off = rng.randrange(0, sz.big - (1 << 20))
            st, b = cl.req("GET", "/big/big.bin", headers={"Range": "bytes=%d-%d" % (off, off + (1 << 20) - 1)})
            assert st == 206 and len(b) == 1 << 20, st
        res["dl_range_1m"] = lat(timed(ranged, sz.reps * 4))
        res["dl_small"] = lat(timed(lambda: cl.req("GET", "/d001/f0001-1.dat"), sz.reps * 4))
        log("%s: download %s MB/s" % (kind, res["dl_big"]["mb_s"]))

        # 4. uploads
        big = os.path.join(data, "big", "big.bin")
        fd = os.open(big, os.O_RDONLY)
        try:
            cls = [Client(srv.port) for _ in range(4)]
            rd = lambda o, n: os.pread(fd, n, o)  # noqa: E731
            hs = chunk_hashes(sz.big, rd)  # the server is timed, not the client's hashing
            t = time.monotonic()
            up2k(cls, "/u/", "big-copy.bin", sz.big, rd, lmod=1700000001, hashes=hs)
            dt = time.monotonic() - t
        finally:
            os.close(fd)
        res["up_big"] = {"mb_s": round(sz.big / dt / 1e6, 1), "s": round(dt, 2)}
        t = time.monotonic()
        small = [small_upload(cl, "/u/small/", i, size=10 << 10) for i in range(sz.small_ups)]
        res["up_small"] = dict(lat(small), files_s=round(sz.small_ups / (time.monotonic() - t), 1))
        log("%s: upload %s MB/s, %s small files/s" % (kind, res["up_big"]["mb_s"], res["up_small"]["files_s"]))
        os.remove(os.path.join(srv.up, "big-copy.bin"))

        # 5. archives (the small-file tree only: a folder, so both answer with the same members)
        res["zip_tree"] = curl_rate(base + "/d002/?zip", reps=3)
        res["tar_tree"] = curl_rate(base + "/d002/?tar", reps=3)
        whole = sz.tree_dirs * sz.tree_files * sz.tree_fsz
        res["tar_all"] = curl_rate(base + "/?tar&pw=alicepw", reps=1) if whole < (2 << 30) else None

        # 6. search
        def srch(q):
            def f():
                st, b = cl.req("POST", "/?srch", json.dumps({"q": q, "n": 100}).encode(),
                               {"Content-Type": "application/json", "Accept": "application/json"})
                assert st == 200 and json.loads(b)["hits"], (st, b[:200])
            return f
        res["search_name"] = lat(timed(srch('name like "*7-1*"'), sz.reps))
        res["search_size"] = lat(timed(srch("size > 0.02"), sz.reps))

        # 7. mixed parallel load
        res["mixed"] = mixed(srv.port, sz)
        log("%s: mixed %s" % (kind, res["mixed"]))
        res["res"] = srv.resources()
    finally:
        srv.stop()
        shutil.rmtree(os.path.join(data, "tree", "_up-" + kind), ignore_errors=True)
        shutil.rmtree(srv.up, ignore_errors=True)
    return res


def mixed(port, sz):
    stop, lock = threading.Event(), threading.Lock()
    lats, errs = [], [0]

    def worker(seed):
        cl, rng, mine, bad = Client(port), random.Random(seed), [], 0
        while not stop.is_set():
            k = rng.random()
            d = rng.randrange(sz.tree_dirs)
            t = time.monotonic()
            try:
                if k < 0.4:
                    st, _ = cl.req("GET", "/d%03d/?ls" % d, headers={"Accept": "application/json"})
                elif k < 0.9:
                    st, _ = cl.req("GET", "/d%03d/f%04d-%d.dat" % (d, rng.randrange(sz.tree_files), d))
                else:
                    st, _ = cl.req("POST", "/?srch", json.dumps({"q": 'name like "*%d*"' % d, "n": 50}).encode(),
                                   {"Content-Type": "application/json", "Accept": "application/json"})
                ok = st == 200
            except Exception:
                ok = False
            mine.append(time.monotonic() - t)
            bad += not ok
        with lock:
            lats.extend(mine)
            errs[0] += bad

    ts = [threading.Thread(target=worker, args=(i,)) for i in range(sz.mixed_clients)]
    t0 = time.monotonic()
    [t.start() for t in ts]
    time.sleep(sz.mixed_secs)
    stop.set()
    [t.join() for t in ts]
    dt = time.monotonic() - t0
    return dict(lat(lats), req_s=round(len(lats) / dt, 1), errors=errs[0], clients=sz.mixed_clients)


# ---------------------------------------------------------------- report

ROWS = [  # (label, key, field, better)
    ("start: listening", "listening_s", None, "low"),
    ("index: start → idle, no load (s)", "index", "to_idle_s", "low"),
    ("index: CPU s", "index", "cpu_s", "low"),
    ("index: peak RSS (MiB)", "index", "peak_rss_mib", "low"),
    ("index: start → idle, with uploads (s)", "index", "to_idle_loaded_s", "low"),
    ("upload 64 KiB during index p50 (ms)", "index", ("uploads_during", "p50_ms"), "low"),
    ("upload 64 KiB during index max (ms)", "index", ("uploads_during", "max_ms"), "low"),
    ("uploads done during index (10/s offered)", "index", ("uploads_during", "n"), "high"),
    ("upload 64 KiB idle p50 (ms)", "index", ("uploads_idle", "p50_ms"), "low"),
    ("?ls 10k entries p50 (ms)", "ls_many", "p50_ms", "low"),
    ("?ls 10k entries p99 (ms)", "ls_many", "p99_ms", "low"),
    ("?ls 10k with ?pw= p50 (ms)", "ls_many_pw", "p50_ms", "low"),
    ("?ls 200 entries p50 (ms)", "ls_small", "p50_ms", "low"),
    ("download 1 file (MB/s)", "dl_big", "mb_s", "high"),
    ("Range 1 MiB p50 (ms)", "dl_range_1m", "p50_ms", "low"),
    ("GET 32 KiB file p50 (ms)", "dl_small", "p50_ms", "low"),
    ("up2k big file (MB/s)", "up_big", "mb_s", "high"),
    ("up2k 10 KiB files (files/s)", "up_small", "files_s", "high"),
    ("zip folder (MB/s)", "zip_tree", "mb_s", "high"),
    ("tar folder (MB/s)", "tar_tree", "mb_s", "high"),
    ("tar everything (MB/s)", "tar_all", "mb_s", "high"),
    ("search name p50 (ms)", "search_name", "p50_ms", "low"),
    ("search size p50 (ms)", "search_size", "p50_ms", "low"),
    ("mixed load (req/s)", "mixed", "req_s", "high"),
    ("mixed load p99 (ms)", "mixed", "p99_ms", "low"),
    ("mixed load errors", "mixed", "errors", "low"),
    ("peak RSS (MiB)", "res", "peak_rss_mib", "low"),
    ("threads at end", "res", "threads", "low"),
]


def get(res, key, field):
    v = res.get(key)
    if field is None or v is None:
        return v
    for f in field if isinstance(field, tuple) else (field,):
        v = v.get(f) if isinstance(v, dict) else None
    return v


def report(results):
    print("\n| measure | upstream | fileparty | rs vs upstream |\n|---|---:|---:|---:|")
    for label, key, field, better in ROWS:
        a, b = (get(results.get(k, {}), key, field) for k in ("up", "rs"))
        ratio = ""
        if isinstance(a, (int, float)) and isinstance(b, (int, float)) and a and b:
            x = a / b if better == "low" else b / a
            ratio = "%.2f× %s" % (x, "better" if x >= 1 else "worse")
        print("| %s | %s | %s | %s |" % (label, "–" if a is None else a, "–" if b is None else b, ratio))


def log(s):
    print("[%s] %s" % (time.strftime("%H:%M:%S"), s), flush=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--quick", action="store_true")
    ap.add_argument("--only", default="up,rs")
    ap.add_argument("--bin", default=os.path.join(ROOT, "target", "release", "fileparty"))
    a = ap.parse_args()
    sz = Size(a.quick)
    data = os.path.join(OUT, "data-quick" if a.quick else "data")
    work = os.path.join(OUT, "work")
    os.makedirs(work, exist_ok=True)
    make_data(data, sz)
    global UP_ROOT
    UP_ROOT = pick_up_root(sz.big + (256 << 20))
    log("uploads go to %s" % (UP_ROOT or work + " (disk: /dev/shm too small)"))
    results = {"when": time.strftime("%Y-%m-%d %H:%M:%S"), "quick": a.quick, "bin": a.bin,
               "up_root": UP_ROOT or work}
    try:
        for kind in a.only.split(","):
            results[kind] = run_one(kind, a.bin, data, work, sz)
    finally:
        if UP_ROOT:
            shutil.rmtree(UP_ROOT, ignore_errors=True)
    path = os.path.join(OUT, "results-%s%s.json" % (time.strftime("%Y%m%d-%H%M%S"), "-quick" if a.quick else ""))
    json.dump(results, open(path, "w"), indent=1)
    report(results)
    log("raw results: %s" % path)


if __name__ == "__main__":
    main()

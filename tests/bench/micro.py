# tests/bench/micro.py: Range 1 MiB and ?ls 10k, both servers, alternating rounds (A/B/A/B), same data as bench.py.
import importlib.util, json, os, random, sys, time
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
spec = importlib.util.spec_from_file_location("bench", ROOT + "/tests/bench/bench.py")
b = importlib.util.module_from_spec(spec); spec.loader.exec_module(b)
data, work = ROOT + "/local/bench/data", ROOT + "/local/bench/work"
os.makedirs(work, exist_ok=True)
binary = ROOT + "/target/release/fileparty"
big = os.path.getsize(data + "/big/big.bin")
ROUNDS, RANGE_N, LS_N = int(sys.argv[1]) if len(sys.argv) > 1 else 3, 300, 30
res = {"rs": {"range": [], "ls": []}, "up": {"range": [], "ls": []}}
srv = {}
for k in ("rs", "up"):
    s = b.Server(k, binary, data, work); s.wait_idle(); srv[k] = s
    print(k, "idle", flush=True)
try:
    for r in range(ROUNDS):
        for k in (("rs", "up") if r % 2 == 0 else ("up", "rs")):
            cl = b.Client(srv[k].port); rng = random.Random(r)
            def ranged():
                off = rng.randrange(0, big - (1 << 20))
                st, body = cl.req("GET", "/big/big.bin", headers={"Range": "bytes=%d-%d" % (off, off + (1 << 20) - 1)})
                assert st == 206 and len(body) == 1 << 20
            def ls():
                st, body = cl.req("GET", "/many/?ls", headers={"Accept": "application/json"})
                assert st == 200
            b.timed(ranged, 20); b.timed(ls, 3)  # warm-up
            res[k]["range"] += b.timed(ranged, RANGE_N)
            res[k]["ls"] += b.timed(ls, LS_N)
            print(r, k, b.lat(res[k]["range"][-RANGE_N:]), b.lat(res[k]["ls"][-LS_N:]), flush=True)
finally:
    for s in srv.values(): s.stop()
print("TOTAL")
for k in res:
    print(k, "range", b.lat(res[k]["range"]), "ls", b.lat(res[k]["ls"]))

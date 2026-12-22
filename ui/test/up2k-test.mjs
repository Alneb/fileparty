import { createHash, randomBytes } from "node:crypto";
import { installShims, WIRE, newRun } from "./up2k-harness.mjs";

const SERVER = process.argv[2] || "http://127.0.0.1:3923";

// Shims live in up2k-harness.mjs so this file and up2k-stress.mjs cannot drift
// apart — the dedup-isolation trap below was originally fixed in only one copy.
installShims(SERVER);

const { uploadFile, API_BASE } = await import("../src/lib/api.js");

// ---- helpers ---------------------------------------------------------------

const sha = (buf) => createHash("sha256").update(buf).digest("hex");

// Every run uploads into its OWN folder with its OWN random content. Both parts
// matter: copyparty dedups by content hash SERVER-WIDE, so re-running with
// fixed bytes makes the second run take the dedup path and upload no chunks at
// all — the chunk-protocol tests would then pass without testing anything.
// Run against a server with a writable root and the index on (dedup needs it), e.g.
//   fileparty -p 3929 --e2ds -v <dir>::rwmd ;  node test/up2k-test.mjs http://127.0.0.1:3929
// without --e2ds "dedup: second upload skipped the wire" fails (no index, nothing to dedup).
const RUN = newRun("t");
// UP2K_PREFIX=/share/<key> runs the whole suite through a share (drop-box/rwmd).
const DIR = `${process.env.UP2K_PREFIX || ""}/${RUN}/`;
// a 1 MiB block, unique per run, but identical every time the same tag is used
// within a run — that is what lets us build files with duplicate chunks.
const blocks = new Map();
const block = (tag) => {
  if (!blocks.has(tag)) blocks.set(tag, randomBytes(1024 * 1024));
  return blocks.get(tag);
};

let pass = 0, fail = 0;
function check(name, ok, detail = "") {
  if (ok) { pass++; console.log(`  ok   ${name}`); }
  else { fail++; console.log(`  FAIL ${name}${detail ? " — " + detail : ""}`); }
}

// Upload `buf` as `name`, then download it back and compare bytes. Round-trip
// comparison is the point: a client can get a 200 for every chunk and still
// have written them to the wrong offsets.
async function roundtrip(name, buf, opts = {}) {
  WIRE.reset();
  const phases = new Set();
  const file = new File([buf], name, { lastModified: Date.now() });
  await uploadFile(DIR, file, (d, t, phase) => phases.add(phase), undefined, opts);

  const res = await fetch(`${SERVER}${DIR}${encodeURIComponent(name)}`);
  if (!res.ok) return { ok: false, why: `download HTTP ${res.status}`, phases };
  const got = Buffer.from(await res.arrayBuffer());
  if (got.length !== buf.length)
    return { ok: false, why: `size ${got.length} != ${buf.length}`, phases };
  if (sha(got) !== sha(buf))
    return { ok: false, why: "content mismatch (chunks landed at wrong offsets?)", phases };
  return {
    ok: true, phases,
    posts: WIRE.posts.length,
    maxChunksPerPost: WIRE.maxChunksPerPost,
    bad: WIRE.statuses.filter((s) => s >= 400),
  };
}

// ---- tests -----------------------------------------------------------------

console.log(`up2k end-to-end against ${API_BASE}, into ${DIR}\n`);

// 1. ordinary small file, single chunk
{
  const buf = randomBytes(1234);
  const r = await roundtrip("small.bin", buf);
  check("small single-chunk file round-trips", r.ok, r.why);
}

// 2. empty file — size 0 has no chunks at all, an easy off-by-one
{
  const r = await roundtrip("empty.bin", Buffer.alloc(0));
  check("empty file round-trips", r.ok, r.why);
}

// 3. multi-chunk file, forces real chunking and stitching. Random so no two
//    chunks collide, which keeps this case independent of the dedup path.
{
  const buf = randomBytes(5 * 1024 * 1024);
  const r = await roundtrip("multi.bin", buf);
  check("5 MiB multi-chunk file round-trips", r.ok, r.why);
}

// 4. THE REGRESSION: a file whose chunk list contains the same hash twice.
//    up2kChunksize() returns 1 MiB here, so [A][B][A][B] is 4 chunks with only
//    2 distinct hashes. The server expands a stitched X-Up2k-Hash header
//    against a DE-DUPLICATED chunk list built from first occurrences and then
//    gap-checks the batch, so mapping a hash to its LAST index (the old bug)
//    makes copyparty reject the batch with "only sibling chunks can be
//    stitched". Content is verified byte-for-byte, so a wrong-offset write
//    fails here too.
{
  const buf = Buffer.concat([block("A"), block("B"), block("A"), block("B")]);
  const r = await roundtrip("dupchunks.bin", buf);
  check("file with duplicate chunks round-trips", r.ok, r.why);
  // Guard: if this ever dedups instead of uploading, the test above proves
  // nothing. Fail loudly rather than reporting a green no-op.
  check("  ...and actually uploaded chunks (not a dedup no-op)", r.phases.has("up"),
        `phases seen: ${[...r.phases].join(",")}`);
}

// 4b. THE DISCRIMINATING CASE. [A][B][A][B] above is symmetric: last-occurrence
//     indices (the old bug) still expand to consecutive positions in the
//     server's de-duplicated list, and the bytes are identical either way, so
//     it passes even when broken. [A][B][C][A] does not: unique hashes are
//     [A,B,C], but last-occurrence maps them to indices 3,1,2 -> the batch is
//     sent as [B,C,A], and the server walks its uniq list off the end trying to
//     find a sibling after C. First-occurrence maps to 0,1,2 -> [A,B,C], which
//     expands and gap-checks cleanly.
{
  const buf = Buffer.concat([block("X"), block("Y"), block("Z"), block("X")]);
  const r = await roundtrip("dup-at-end.bin", buf);
  check("duplicate chunk at END of file round-trips", r.ok, r.why);
  check("  ...and actually uploaded chunks (not a dedup no-op)", r.phases.has("up"),
        `phases seen: ${[...r.phases].join(",")}`);
}

// 4c. Duplicate chunk at the end of a file large enough to STITCH. This is the
//     case that actually breaks: stitching is what puts several chunk hashes in
//     one X-Up2k-Hash header, and only then does the server walk its
//     de-duplicated list looking for siblings. Small files send one chunk per
//     POST (adaptive stitch size), so they can never expose it.
//     48 MiB / 1 MiB chunks, last chunk repeats the first: unique hashes are
//     h0..h46, but last-occurrence maps h0 to index 47, so the final batch runs
//     off the end of the server's uniq list.
{
  const uniq = [];
  for (let i = 0; i < 47; i++) uniq.push(randomBytes(1024 * 1024));
  const buf = Buffer.concat([...uniq, uniq[0]]);
  const r = await roundtrip("big-dup-at-end.bin", buf);
  check("48 MiB file, duplicate chunk at end, stitched", r.ok, r.why);
  // These two guards are the point: without them the test can pass while
  // never stitching (one chunk per POST exercises no header expansion) or
  // while the server rejected batches that a later retry quietly fixed up.
  check("  ...and actually STITCHED (>1 chunk in some POST)", r.maxChunksPerPost > 1,
        `max chunks/POST = ${r.maxChunksPerPost} over ${r.posts} POSTs`);
  check("  ...and the server rejected nothing", r.ok && r.bad?.length === 0,
        `rejected statuses: ${(r.bad || []).join(",")}`);
}

// 5. a file that is ENTIRELY one repeated chunk — every hash identical
{
  const buf = Buffer.concat([block("S"), block("S"), block("S")]);
  const r = await roundtrip("allsame.bin", buf);
  check("file of all-identical chunks round-trips", r.ok, r.why);
  check("  ...and actually uploaded chunks (not a dedup no-op)", r.phases.has("up"),
        `phases seen: ${[...r.phases].join(",")}`);
}

// 6. re-uploading identical content must take the dedup path, not re-send
{
  const buf = Buffer.concat([block("D1"), block("D2"), block("D3")]);
  const first = await roundtrip("dedup-a.bin", buf);
  const second = await roundtrip("dedup-b.bin", buf);
  check("dedup: identical content uploads twice", first.ok && second.ok, first.why || second.why);
  check("dedup: second upload skipped the wire", second.phases.has("dedup"),
        `phases seen: ${[...second.phases].join(",")}`);
}

// 7. overwrite an existing name via opts.replace
{
  const buf = Buffer.concat([block("R1"), block("R2")]);
  const r = await roundtrip("small.bin", buf, { replace: true });
  check("replace overwrites an existing file", r.ok, r.why);
}

// 8. a folder whose name needs encoding (# ? %): the chunk URL comes from the
// server's raw `purl`, which the client must encode (it once broke the upload)
{
  const odd = "we#ird? 100%";
  const buf = Buffer.concat([block("O1"), block("O2")]);
  WIRE.reset();
  const file = new File([buf], "odd.bin", { lastModified: Date.now() });
  let err = "";
  const phases = new Set();
  try {
    await uploadFile(`${DIR}${odd}/`, file, (d, t, p) => phases.add(p), undefined, {});
  } catch (e) {
    err = String(e?.message || e);
  }
  const res = await fetch(`${SERVER}${DIR}${encodeURIComponent(odd)}/odd.bin`);
  const got = res.ok ? Buffer.from(await res.arrayBuffer()) : Buffer.alloc(0);
  check("upload into a folder named with # ? %", !err && sha(got) === sha(buf),
        err || `download HTTP ${res.status}, ${got.length} bytes`);
  const fb = [...phases].find((p) => String(p).startsWith("fallback"));
  check("  ...over up2k (no bput fallback)", !fb, fb);
}

console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);

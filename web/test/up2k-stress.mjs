// Upload stress test: does up2k survive a flaky link, and does it ever leave
// junk behind?
//
// The symptom that motivated this: piles of leftover *.PARTIAL files and failed
// uploads on a server behind a reverse proxy that was dying mid-upload. A
// .PARTIAL that outlives a finished upload means the client gave up somewhere
// copyparty could not clean up after it.
//
// Run:
//   python3 -m copyparty -i 127.0.0.1 -p 3923 -v <dir>::rwmd --wram --no-thumb
//   node test/up2k-stress.mjs <srv-dir> [http://127.0.0.1:3923]
//
// <srv-dir> is the volume's real path, so the test can inspect it for .PARTIAL
// leftovers — that check is the whole point and cannot be done over HTTP.

import { createHash } from "node:crypto";
import { readdirSync, statSync } from "node:fs";
import { join } from "node:path";
import { installShims, FAULT, WIRE, newRun, block, randomBytes } from "./up2k-harness.mjs";

const SRV_DIR = process.argv[2];
const SERVER = process.argv[3] || "http://127.0.0.1:3923";
if (!SRV_DIR) {
  console.error("usage: node test/up2k-stress.mjs <server-volume-dir> [url]");
  process.exit(2);
}

installShims(SERVER);
const { uploadFile } = await import("../src/lib/api.js");

const sha = (b) => createHash("sha256").update(b).digest("hex");
let pass = 0, fail = 0;
const check = (name, ok, detail = "") => {
  if (ok) { pass++; console.log(`  ok   ${name}`); }
  else { fail++; console.log(`  FAIL ${name}${detail ? " — " + detail : ""}`); }
};

// Walk the real volume looking for copyparty's temp files. Anything still here
// once uploads have settled is leftover state.
function partials() {
  const out = [];
  const walk = (d) => {
    let ents;
    try { ents = readdirSync(d, { withFileTypes: true }); } catch { return; }
    for (const e of ents) {
      const p = join(d, e.name);
      if (e.isDirectory()) walk(p);
      else if (/\.PARTIAL$/i.test(e.name)) out.push(p);
    }
  };
  walk(SRV_DIR);
  return out;
}

async function verify(dir, name, buf) {
  const res = await fetch(`${SERVER}/${dir}/${encodeURIComponent(name)}`);
  if (!res.ok) return `download HTTP ${res.status}`;
  const got = Buffer.from(await res.arrayBuffer());
  if (got.length !== buf.length) return `size ${got.length} != ${buf.length}`;
  if (sha(got) !== sha(buf)) return "content mismatch";
  return null;
}

// Upload `files` with the same concurrency the real UI uses (App.svelte
// UQ_PAR = 3), since contention between files is part of what we are testing.
async function uploadAll(dir, files, opts = {}) {
  const queue = files.slice();
  const errors = [];
  const worker = async () => {
    for (;;) {
      const f = queue.shift();
      if (!f) return;
      try {
        await uploadFile(`/${dir}/`, new File([f.buf], f.name, { lastModified: Date.now() }),
                         undefined, opts.signal, {});
      } catch (e) {
        errors.push(`${f.name}: ${e.message || e}`);
      }
    }
  };
  await Promise.all(Array.from({ length: 3 }, worker));
  return errors;
}

console.log(`up2k STRESS against ${SERVER}\n  volume: ${SRV_DIR}\n`);

// ---------------------------------------------------------------- scenario 1
// Baseline: many files, mixed sizes, 3 concurrent, no faults.
{
  const dir = newRun();
  const files = [
    { name: "a-tiny.bin", buf: randomBytes(999) },
    { name: "b-1mib.bin", buf: block("b", 1) },
    { name: "c-5mib.bin", buf: randomBytes(5 * 1024 * 1024) },
    { name: "d-dup.bin", buf: Buffer.concat([block("x"), block("y"), block("x")]) },
    { name: "e-empty.bin", buf: Buffer.alloc(0) },
    { name: "f-12mib.bin", buf: randomBytes(12 * 1024 * 1024) },
  ];
  FAULT.reset(0);
  const errs = await uploadAll(dir, files);
  check("clean run: no upload errors", errs.length === 0, errs.join("; "));
  let bad = [];
  for (const f of files) { const w = await verify(dir, f.name, f.buf); if (w) bad.push(f.name + ": " + w); }
  check("clean run: all files byte-identical", bad.length === 0, bad.join("; "));
  check("clean run: no .PARTIAL left behind", partials().length === 0, partials().join(", "));
}

// ---------------------------------------------------------------- scenario 2
// THE REGRESSION SCENARIO: a flaky proxy. 25% of chunk POSTs fail, including
// the "server got it but client was told otherwise" mode that produces
// "already got that" / "already being written to" on the retry.
{
  const dir = newRun();
  // Many medium files, i.e. the bulk-upload shape that actually hurt in
  // production — not one huge file. Adaptive stitching means a single large
  // file is only a handful of requests, so it barely exercises retry paths.
  const files = [];
  for (let i = 0; i < 24; i++)
    files.push({ name: `flaky-${i}.bin`, buf: randomBytes((1 + (i % 4)) * 1024 * 1024 + i) });
  files.push({ name: "flaky-dup.bin", buf: Buffer.concat([block("p"), block("q"), block("p"), block("q")]) });
  FAULT.reset(0.25, ["drop", "after", "status"]);
  const t0 = Date.now();
  const errs = await uploadAll(dir, files);
  const secs = ((Date.now() - t0) / 1000).toFixed(1);
  const hits = FAULT.hits, elig = FAULT.eligible;   // read BEFORE reset, which zeroes them
  FAULT.reset(0);
  // Without this the whole scenario is theatre: if no fault ever fired, the
  // "survives a flaky link" checks below pass while testing a clean link.
  check("flaky link: a meaningful number of faults fired", hits >= 10 && elig >= 40, `hits=${hits} of ${elig} eligible requests`);
  check(`flaky link (25% chunk failures, ${hits} injected): uploads still succeed`,
        errs.length === 0, errs.join("; "));
  let bad = [];
  for (const f of files) { const w = await verify(dir, f.name, f.buf); if (w) bad.push(f.name + ": " + w); }
  check("flaky link: all files byte-identical", bad.length === 0, bad.join("; "));
  check("flaky link: no .PARTIAL left behind", partials().length === 0, partials().join(", "));
  console.log(`       (took ${secs}s)`);
}

// ---------------------------------------------------------------- scenario 3
// Brutal: 60% failure rate on a single file. Should still converge, not spin.
{
  const dir = newRun();
  const bfiles = [];
  for (let i = 0; i < 8; i++) bfiles.push({ name: `brutal-${i}.bin`, buf: randomBytes(3 * 1024 * 1024 + i) });
  FAULT.reset(0.6, ["drop", "after", "status"]);
  const t0 = Date.now();
  const errs = await uploadAll(dir, bfiles);
  const secs = (Date.now() - t0) / 1000;
  const hits2 = FAULT.hits, elig2 = FAULT.eligible;
  FAULT.reset(0);
  check("brutal link: a meaningful number of faults fired", hits2 >= 10 && elig2 >= 20, `hits=${hits2} of ${elig2} eligible requests`);
  check(`brutal link (60% failures, ${hits2} injected): converged in ${secs.toFixed(1)}s`,
        errs.length === 0, errs.join("; "));
  {
    let bad = [];
    for (const f of bfiles) { const w = await verify(dir, f.name, f.buf); if (w) bad.push(f.name + ": " + w); }
    check("brutal link: all files byte-identical", bad.length === 0, bad.join("; "));
  }
  check("brutal link: no .PARTIAL left behind", partials().length === 0, partials().join(", "));
}

// ---------------------------------------------------------------- scenario 4
// Same content, same folder, uploaded concurrently by two "tabs". This is what
// provokes "that chunk is already being written to" for real.
{
  const dir = newRun();
  const buf = randomBytes(6 * 1024 * 1024);
  FAULT.reset(0);
  const mk = (n) => uploadFile(`/${dir}/`, new File([buf], n, { lastModified: Date.now() }), undefined, undefined, {});
  const res = await Promise.allSettled([mk("race-a.bin"), mk("race-b.bin"), mk("race-c.bin")]);
  const rej = res.filter((r) => r.status === "rejected").map((r) => String(r.reason?.message || r.reason));
  check("concurrent identical uploads: none rejected", rej.length === 0, rej.join("; "));
  let bad = [];
  for (const n of ["race-a.bin", "race-b.bin", "race-c.bin"]) {
    const w = await verify(dir, n, buf); if (w) bad.push(n + ": " + w);
  }
  check("concurrent identical uploads: all byte-identical", bad.length === 0, bad.join("; "));
  check("concurrent identical uploads: no .PARTIAL left", partials().length === 0, partials().join(", "));
}

// ---------------------------------------------------------------- scenario 5
// Cancel mid-upload, then re-upload the same file. A cancelled upload DOES
// legitimately leave a .PARTIAL (copyparty keeps it so the transfer can
// resume), so this asserts the resume works and the file ends up correct.
{
  const dir = newRun();
  const buf = randomBytes(16 * 1024 * 1024);
  const ac = new AbortController();
  FAULT.reset(0);
  // Abort as soon as the upload phase actually starts. A timer is a race here:
  // on localhost this file can finish before any wall-clock delay elapses, and
  // then "cancel" silently tests nothing.
  let cancelled = false, sawUp = false;
  try {
    await uploadFile(`/${dir}/`, new File([buf], "resume.bin", { lastModified: Date.now() }),
                     (d, t, phase) => {
                       if (phase === "up" && !sawUp) { sawUp = true; ac.abort(); }
                     }, ac.signal, {});
  } catch (e) { cancelled = e.name === "AbortError"; }
  check("cancel: upload phase was actually reached", sawUp);
  check("cancel: aborts with AbortError", cancelled);

  // resume with a fresh signal — up2k should send only what is still missing
  WIRE.reset();
  const errs = await uploadAll(dir, [{ name: "resume.bin", buf }]);
  check("resume after cancel: completes", errs.length === 0, errs.join("; "));
  check("resume after cancel: byte-identical", (await verify(dir, "resume.bin", buf)) === null);
  check("resume after cancel: no .PARTIAL left", partials().length === 0, partials().join(", "));
}

console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);

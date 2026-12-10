# Kani proofs

[Kani](https://github.com/model-checking/kani) is a bounded model checker for Rust (it translates
the code to CBMC). A `#[kani::proof]` harness is checked for **every** value of its
`kani::any()` inputs — up to the loop bounds given with `#[kani::unwind]` — not for samples the
way unit and proptest tests are. A harness passes only if no assertion can fail, no arithmetic
can overflow, no index can go out of bounds and nothing can panic for any input.

The user (2026-12-05, session 014), after the third security review: "there is a theorem prover
kani that we could use, but it uses a lot of ram" → chose "harnesses + CI job".

## Where it runs
- **CI only** (`.github/workflows/ci.yml`, job `kani`, `model-checking/kani-github-action@v1`
  with `-p fp-config -p fp-up2k`). CBMC needs several GB of RAM per harness; on the laptop that
  risks systemd-oomd killing the desktop session on a small development machine.
- Locally, by hand on a machine with RAM to spare: `cargo install --locked kani-verifier &&
  cargo kani setup`, then `cargo kani -p fp-config -p fp-up2k`.
- The harnesses live in `#[cfg(kani)] mod proofs;` modules, so normal builds, clippy and tests
  never compile them. The workspace lint table declares `cfg(kani)` (`unexpected_cfgs`).

## What is proven, and why these
Small, pure functions whose inputs come straight from a client and whose failure would be a
security bug. Async handlers, the database and the filesystem are out of reach for a model
checker; they keep their unit, integration and browser tests.

| harness | crate | property |
|---|---|---|
| `subchunk_end_stays_in_the_chunk` | fp-up2k | For any client offset / length / chunk length: an accepted subchunk POST ends inside its chunk and covers exactly `post_len` bytes; a refusal happens only when it does not fit (or the sum overflows). This is the check whose missing overflow guard was a session-009 finding (SECURITY.md §16, AUDIT-2026-12). Extracted to `proto::subchunk_end` so it can be proven alone. |
| `chunk_size_is_total_and_bounds_the_chunk_list` | fp-up2k | `chunk_size` terminates without overflow for every u64 file size a handshake can claim, returns ≥ 1 MiB and leaves ≤ 4096 chunks (the bound on the per-upload chunk list). Worst case `u64::MAX`: 65 loop rounds, so `unwind(70)`. |
| `vpath_parse_is_normal_and_cannot_climb` | fp-config | For every ASCII path up to 8 bytes: an accepted `VPath` has no empty, `.` or `..` segment (cannot name anything above the root), no leading/trailing `/`, no control character, and parsing it again yields the same path; a refusal happens only for a control character. 8 bytes contain every local combination of `/`, `.`, `..` the rules look at. |

## Candidates for later
- `cors::normalise` + the same-origin comparison, `cache304::setck`'s cookie filter,
  `wopi::frame_ancestors`: all live in fp-http, which pulls in axum/hyper/cap-std; model
  checking that crate is slow and brittle. Moving the pure parts into a small crate (or
  `fp-config`) would make them provable.
- `up2k` `check_name` (upload names) and `proto::parse_hash_header`.

## Notes
- The first CI run is the first time the harnesses are compiled with Kani (it is not installed
  on the laptop); if the `kani` job fails on a toolchain detail rather than a property, fix the
  harness, not the property.

_Updated in session-014 — 2026-12-05._

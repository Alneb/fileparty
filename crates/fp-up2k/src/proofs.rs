//! Kani proofs (docs/KANI.md): properties checked for *every* input, not samples. Run in CI
//! (`cargo kani -p fp-up2k`); Kani needs several GB of RAM, so never on the laptop.

use crate::proto::{chunk_size, subchunk_end};

/// A subchunk POST can never write outside its chunk, for any client-chosen offset and
/// length, and a request that fits is never refused.
#[kani::proof]
fn subchunk_end_stays_in_the_chunk() {
    let (offset, post_len, chunk_len): (u64, u64, u64) = (kani::any(), kani::any(), kani::any());
    match subchunk_end(offset, post_len, chunk_len) {
        Some(end) => {
            assert!(end <= chunk_len);
            assert!(end >= offset);
            assert_eq!(end - offset, post_len);
        }
        None => {
            // refused only when it does not fit
            assert!(offset.checked_add(post_len).is_none_or(|e| e > chunk_len));
        }
    }
}

/// `chunk_size` terminates without overflow for every file size a client can claim (the
/// handshake's `size` is a client u64), is at least 1 MiB, and leaves at most 4096 chunks —
/// which bounds the per-upload chunk list the server keeps. (65 loop rounds at most: the
/// worst case is `u64::MAX`, checked by hand in session 014.)
#[kani::proof]
#[kani::unwind(70)]
fn chunk_size_is_total_and_bounds_the_chunk_list() {
    let size: u64 = kani::any();
    let cs = chunk_size(size);
    assert!(cs >= 1024 * 1024);
    assert!(size.div_ceil(cs) <= 4096);
}

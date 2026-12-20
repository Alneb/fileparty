//! Property tests for the parts of up2k that read client input directly (audit §2 parser fuzz
//! pass): the handshake's file size, the `X-Up2k-Hash` header, and upload file names.

use fp_config::VPath;
use proptest::prelude::*;

use crate::names::check_name;
use crate::proto::{MAX_CHUNKS, chunk_count, chunk_size, parse_hash_header};

/// Sizes near the edges matter most (powers of two, `u64::MAX`), so they are mixed in.
fn size() -> impl Strategy<Value = u64> {
    prop_oneof![
        any::<u64>(),
        (0u32..64).prop_map(|p| 1u64 << p),
        (0u32..64).prop_map(|p| (1u64 << p).wrapping_sub(1)),
        Just(u64::MAX),
    ]
}

fn hash_header() -> impl Strategy<Value = String> {
    let full = "[A-Za-z0-9_-]{44}";
    prop_oneof![
        any::<String>(),
        (full, "[0-9]", "[A-Za-z0-9_-]{0,40}").prop_map(|(a, n, p)| format!("{a},{n},{p}")),
        (full, prop::collection::vec("[ -~]{0,46}", 0..6))
            .prop_map(|(a, rest)| std::iter::once(a).chain(rest).collect::<Vec<_>>().join(",")),
        // non-ASCII in the packed form: chunking by bytes must not split a character
        (full, "[1-4]", "[é€😀a]{0,8}").prop_map(|(a, n, p)| format!("{a},{n},{p}")),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4096, ..ProptestConfig::default() })]

    /// The handshake's `size` is whatever the client says: the chunk size must be defined for
    /// every `u64` (no overflow, no endless loop), and the chunk count stay within the cap the
    /// handshake checks against.
    #[test]
    fn chunking_is_total(size in size()) {
        let cs = chunk_size(size);
        prop_assert!(cs >= 1 << 20);
        let n = chunk_count(size);
        // 4096 is below MAX_CHUNKS, so a handshake for any size can list its chunks
        prop_assert!(n <= 4096, "{size}: {n} chunks of {cs}");
        prop_assert_eq!(n as u64, size.div_ceil(cs));
    }

    /// Whatever the header, what comes out is bounded and printable.
    #[test]
    fn hash_header_output_is_bounded(v in hash_header()) {
        if let Some(h) = parse_hash_header(&v) {
            prop_assert_eq!(h.first.as_str().len(), 44);
            prop_assert!(h.siblings.len() < MAX_CHUNKS);
            for s in &h.siblings {
                prop_assert!(!s.is_empty() && s.len() <= 44 && s.bytes().all(|b| b.is_ascii_graphic()), "{s:?}");
            }
        }
    }

    /// An accepted upload name is exactly one path segment: joined to a folder it adds that
    /// name and nothing else (no `..`, no separator, nothing `VPath` would rewrite or refuse).
    #[test]
    fn accepted_names_are_one_segment(name in prop_oneof![
        any::<String>(),
        "[./\\\\a\u{0}\n\u{85}]{0,6}",
        Just("x".repeat(300)),
    ]) {
        if let Ok(n) = check_name(&name) {
            prop_assert_eq!(&n, &name);
            let dir = VPath::parse("music/album").unwrap();
            let joined = dir.join(&n).unwrap();
            let segs: Vec<&str> = joined.segments().collect();
            prop_assert_eq!(segs, vec!["music", "album", n.as_str()]);
            prop_assert!(n.len() <= 255 - 40);
        }
    }
}

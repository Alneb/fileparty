//! Kani proofs (docs/KANI.md): properties checked for *every* input up to a length bound.
//! Run in CI (`cargo kani -p fp-config`); Kani needs several GB of RAM, so never on the laptop.

use crate::types::VPath;

/// Longest raw path the proof explores. Every rule `VPath::parse` applies is about one or two
/// neighbouring characters (`/`, `.`, `..`, control characters), so short inputs already
/// contain every combination of them; 8 bytes include `/../../` style climbs and `a/./b`.
const N: usize = 8;

/// Any ASCII string of up to `N` bytes.
fn any_ascii() -> String {
    let bytes: [u8; N] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= N);
    for b in &bytes[..len] {
        kani::assume(b.is_ascii());
    }
    String::from_utf8(bytes[..len].to_vec()).unwrap()
}

/// What every path the server acts on looks like: no empty, `.` or `..` segment (so it can
/// never climb above the root), no leading or trailing `/`, no control character; and
/// normalising twice changes nothing (a path that was checked once stays the path used).
#[kani::proof]
#[kani::unwind(10)]
fn vpath_parse_is_normal_and_cannot_climb() {
    let raw = any_ascii();
    if let Ok(p) = VPath::parse(&raw) {
        let s = p.as_str();
        assert!(!s.starts_with('/') && !s.ends_with('/'));
        assert!(!s.chars().any(|c| c.is_control()));
        if !s.is_empty() {
            for seg in s.split('/') {
                assert!(!seg.is_empty() && seg != "." && seg != "..");
            }
        }
        assert!(VPath::parse(s) == Ok(p.clone()));
    } else {
        // refused only for a control character (NUL included); the length cap is beyond N
        assert!(raw.chars().any(|c| c.is_control()));
    }
}

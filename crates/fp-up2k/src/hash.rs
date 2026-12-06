//! SHA-512, the hash behind chunk hashes, warks and the indexer's content hash: OpenSSL's,
//! through the system library. Its hand-tuned AVX2/BMI2 assembly hashes ~45 % faster than the
//! `sha2` and `ring` crates on CPUs without SHA-512 instructions (Ryzen 7 6800U: 620 vs
//! 430 MB/s, session 005, `tests::sha512_speed`). Upstream's Python uses the same OpenSSL, and
//! hashing is most of an upload's CPU, so this keeps up2k at least as fast. One type, so the
//! choice lives here.

/// Incremental SHA-512.
#[derive(Clone)]
pub struct Sha512(openssl::sha::Sha512);

impl Sha512 {
    pub fn new() -> Sha512 {
        Sha512(openssl::sha::Sha512::new())
    }

    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    pub fn finalize(self) -> [u8; 64] {
        self.0.finish()
    }

    /// The hash of `data` in one go.
    pub fn digest(data: impl AsRef<[u8]>) -> [u8; 64] {
        openssl::sha::sha512(data.as_ref())
    }
}

impl Default for Sha512 {
    fn default() -> Sha512 {
        Sha512::new()
    }
}

impl std::fmt::Debug for Sha512 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sha512 { .. }")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_reference_and_is_incremental() {
        use sha2::Digest;
        let data: Vec<u8> = (0..300_000u32).map(|i| (i * 7 + i / 13) as u8).collect();
        let reference = sha2::Sha512::digest(&data);
        assert_eq!(Sha512::digest(&data)[..], reference[..]);
        let mut h = Sha512::new();
        for piece in data.chunks(4097) {
            h.update(piece);
        }
        let mut copy = h.clone();
        assert_eq!(h.finalize()[..], reference[..]);
        copy.update(b"x");
        assert_ne!(copy.finalize()[..], reference[..], "a clone is independent");
        assert_eq!(Sha512::digest(b"")[..], sha2::Sha512::digest(b"")[..]);
    }
}

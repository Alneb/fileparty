//! The wire-level pieces of up2k that must match upstream byte for byte: chunk size, chunk hash
//! and wark formats, and the stitched `X-Up2k-Hash` header.

use crate::hash::Sha512;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE;

/// upstream `--warksalt`; it "serves no purpose" (upstream's words) but is part of the wark.
pub const WARK_SALT: &str = "hunter2";

/// Largest number of chunks a handshake may list (upstream: 16 TiB at the largest chunk size).
pub const MAX_CHUNKS: usize = 512 * 1024;

/// One chunk's hash: the first 33 bytes of its SHA-512, urlsafe base64 (44 characters).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChunkHash(String);

impl ChunkHash {
    pub fn parse(s: &str) -> Option<ChunkHash> {
        let ok = s.len() == 44
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        ok.then(|| ChunkHash(s.to_owned()))
    }

    pub fn of(data: &[u8]) -> ChunkHash {
        Self::from_digest(&Sha512::digest(data))
    }

    pub fn from_digest(d: &[u8]) -> ChunkHash {
        ChunkHash(URL_SAFE.encode(&d[..33]))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The server-side file identifier: derived from the chunk hashes (content) or, for files
/// without chunks, from metadata. Opaque to clients.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Wark(String);

impl Wark {
    /// upstream `up2k_wark_from_hashlist`.
    pub fn from_hashes(size: u64, hashes: &[ChunkHash]) -> Wark {
        let mut v = format!("{WARK_SALT}\n{size}");
        for h in hashes {
            v.push('\n');
            v.push_str(h.as_str());
        }
        Wark(URL_SAFE.encode(&Sha512::digest(v.as_bytes())[..33]))
    }

    /// The wark of `size` bytes read from `r` (the indexer's lazy hasher; a whole file).
    pub fn of_reader(r: &mut dyn std::io::Read, size: u64) -> std::io::Result<Wark> {
        let csz = chunk_size(size);
        let mut hashes = Vec::with_capacity(chunk_count(size));
        let mut buf = vec![0u8; 1 << 20];
        let mut left = size;
        while left > 0 {
            let mut h = Sha512::new();
            let mut in_chunk = csz.min(left);
            left -= in_chunk;
            while in_chunk > 0 {
                let n = (buf.len() as u64).min(in_chunk) as usize;
                r.read_exact(&mut buf[..n])?; // a file shorter than its row: an error, no hash
                h.update(&buf[..n]);
                in_chunk -= n as u64;
            }
            hashes.push(ChunkHash::from_digest(&h.finalize()));
        }
        Ok(Wark::from_hashes(size, &hashes))
    }

    /// upstream `up2k_wark_from_metadata` (empty files: no content to identify them by).
    pub fn from_metadata(size: u64, lmod: i64, dir: &str, name: &str) -> Wark {
        let v = format!("{WARK_SALT}\n{lmod}\n{size}\n{dir}\n{name}");
        let b = URL_SAFE.encode(Sha512::digest(v.as_bytes()));
        Wark(format!("#{b}")[..44].to_owned())
    }

    /// A wark as a client sends it back (`X-Up2k-Wark`); only looked up, never trusted.
    pub fn parse(s: &str) -> Option<Wark> {
        let ok = s.len() == 44
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'#'));
        ok.then(|| Wark(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// upstream `up2k_chunksize`: 1 MiB, growing until there are at most 256 chunks (or, from
/// 32 MiB on, at most 4096).
pub fn chunk_size(file_size: u64) -> u64 {
    let mut cs: u64 = 1024 * 1024;
    let mut step: u64 = 512 * 1024;
    loop {
        for mul in [1, 2] {
            let n = file_size.div_ceil(cs);
            if n <= 256 || (cs >= 32 * 1024 * 1024 && n <= 4096) {
                return cs;
            }
            cs += step;
            step *= mul;
        }
    }
}

/// Where a subchunk POST ends inside its chunk: `offset + post_len`, or `None` when that sum
/// overflows or passes the chunk's end. Both inputs come from the client; a wrapped sum would
/// slip past a plain `>` check and let the write exceed the reserved chunk (bypassing df/maxb).
/// Proven for every input by Kani (`proofs::subchunk_end_stays_in_the_chunk`).
pub fn subchunk_end(offset: u64, post_len: u64, chunk_len: u64) -> Option<u64> {
    offset.checked_add(post_len).filter(|e| *e <= chunk_len)
}

/// How many chunks a file of `size` has.
pub fn chunk_count(size: u64) -> usize {
    size.div_ceil(chunk_size(size)) as usize
}

/// A chunk reference in `X-Up2k-Hash`: the first is a full hash, the rest of a stitched batch
/// are prefixes to be expanded against the upload's chunk list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashHeader {
    pub first: ChunkHash,
    pub siblings: Vec<String>,
}

/// Parse `X-Up2k-Hash`: `<hash>`, `<hash>,<hash>,…` (old clients), or
/// `<hash>,<plen>,<packed prefixes>` (one digit `plen`, prefixes concatenated).
pub fn parse_hash_header(v: &str) -> Option<HashHeader> {
    let parts: Vec<&str> = v.split(',').map(str::trim).collect();
    let first = ChunkHash::parse(parts.first()?)?;
    let siblings: Vec<String> = match parts.as_slice() {
        [_] => Vec::new(),
        [_, plen, packed] if plen.len() == 1 => {
            let n: usize = plen.parse().ok().filter(|&n| n > 0)?;
            if !packed.len().is_multiple_of(n) || !packed.is_ascii() {
                return None;
            }
            packed
                .as_bytes()
                .chunks(n)
                .map(|c| String::from_utf8_lossy(c).into_owned())
                .collect()
        }
        [_, rest @ ..] => rest.iter().map(|s| (*s).to_owned()).collect(),
        [] => return None,
    };
    if siblings.len() >= MAX_CHUNKS
        || siblings
            .iter()
            .any(|s| s.is_empty() || s.len() > 44 || !s.bytes().all(|b| b.is_ascii_graphic()))
    {
        return None;
    }
    Some(HashHeader { first, siblings })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_sizes_match_upstream() {
        // values from upstream's up2k_chunksize
        assert_eq!(chunk_size(0), 1 << 20);
        assert_eq!(chunk_size(256 << 20), 1 << 20);
        assert_eq!(chunk_size((256 << 20) + 1), (1 << 20) + (512 << 10));
        assert_eq!(chunk_size(1 << 30), 4 << 20);
        assert_eq!(chunk_size(100 << 30), 32 << 20);
        assert_eq!(chunk_count(0), 0);
        assert_eq!(chunk_count(1), 1);
        assert_eq!(chunk_count(5 << 20), 5);
    }

    #[test]
    fn reader_wark_matches_the_chunk_list() {
        // > 256 MiB would be slow here; chunk boundaries are covered by 3 MiB + 1 at 1 MiB chunks
        let data: Vec<u8> = (0..(3 << 20) + 1).map(|i| (i % 251) as u8).collect();
        let hashes: Vec<_> = data.chunks(1 << 20).map(ChunkHash::of).collect();
        let w = Wark::of_reader(&mut &data[..], data.len() as u64).unwrap();
        assert_eq!(w, Wark::from_hashes(data.len() as u64, &hashes));
        assert_eq!(
            Wark::of_reader(&mut &b"hello"[..], 5).unwrap().as_str(),
            "SujrFjnwhXb1MaJlfDG3VowMCSwzWzvxn2xNgajlwUHm"
        );
        assert!(Wark::of_reader(&mut &b"hel"[..], 5).is_err(), "short read");
    }

    #[test]
    fn warks_match_upstream() {
        // computed with upstream's up2k_wark_from_hashlist / _from_metadata (python3)
        let h = ChunkHash::of(b"hello");
        assert_eq!(h.as_str(), "m3HSJL1i83hdltRq0-o9czGb-8KJDKra4t_3JRlnPKcj");
        let w = Wark::from_hashes(5, std::slice::from_ref(&h));
        assert_eq!(w.as_str(), WARK_HELLO);
        let m = Wark::from_metadata(0, 1700000000, "a/b", "x.txt");
        assert_eq!(m.as_str(), WARK_META);
        assert!(Wark::parse(m.as_str()).is_some());
    }

    const WARK_HELLO: &str = "SujrFjnwhXb1MaJlfDG3VowMCSwzWzvxn2xNgajlwUHm";
    const WARK_META: &str = "#EvWYsfNdQN8FegkQkP3y5gikDWpZXQvw5SnsW1Mj4cC";

    #[test]
    fn hash_header_forms() {
        let a = "A".repeat(44);
        let h = parse_hash_header(&a).unwrap();
        assert!(h.siblings.is_empty());
        let h = parse_hash_header(&format!("{a},3,abcdefghi")).unwrap();
        assert_eq!(h.siblings, ["abc", "def", "ghi"]);
        let h = parse_hash_header(&format!("{a},{a}")).unwrap();
        assert_eq!(h.siblings, std::slice::from_ref(&a));
        assert!(parse_hash_header("short").is_none());
        assert!(parse_hash_header(&format!("{a},3,abcd")).is_none());
        assert!(parse_hash_header(&format!("{a},0,")).is_none());
    }
}

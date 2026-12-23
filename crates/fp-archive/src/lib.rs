//! fp-archive: streaming archives of a folder (`?zip`, `?zip=dos`, `?zip=crc`, `?tar`,
//! `?tar=pax`, `?tar=gz|bz2|xz[:level]`) and browsing inside zip files (`?zls`, `?zget=`), for the
//! comic reader.
//!
//! Writers are synchronous and write to any `Write` (the HTTP layer bridges it to the response
//! body on a blocking thread), so nothing is buffered beyond one copy buffer. Zip is written by
//! `zipw` (stored, like upstream's default; data descriptors unless CRC-first; zip64 as needed).
//! Entries come from `fp_vfs::Walker`, so permissions and containment are the VFS's.

use std::fs::File;
use std::io::{self, Read, Write};
use std::time::UNIX_EPOCH;

use fp_vfs::{OpenMode, WalkItem};

/// An archive format, from the query as upstream reads it (`?zip=…`, `?tar=…`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Zip(ZipOpts),
    Tar(TarOpts),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipOpts {
    pub names: ZipNames,
    /// Each file's CRC before its data: no data descriptors (see `zipw`).
    pub crc_first: bool,
}

/// How zip entry names are encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZipNames {
    /// UTF-8, flagged (bit 11) when not plain ASCII.
    Utf8,
    /// The DOS code page, unflagged, for tools that ignore the flag.
    Cp437,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TarOpts {
    /// POSIX pax headers (long and non-ASCII names, huge sizes as `path=`/`size=` records)
    /// instead of GNU ones (upstream's default: wider support).
    pub pax: bool,
    pub cmp: TarCmp,
}

/// Compression around a tar, with its level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TarCmp {
    None,
    /// gzip 0–9 (upstream default 3)
    Gz(u32),
    /// bzip2 1–9 (upstream default 2)
    Bz2(u32),
    /// xz 0–9 (upstream default 1)
    Xz(u32),
}

impl Format {
    /// The plain zip (`?zip`).
    pub const ZIP: Format = Format::Zip(ZipOpts {
        names: ZipNames::Utf8,
        crc_first: false,
    });
    /// The plain tar (`?tar`).
    pub const TAR: Format = Format::Tar(TarOpts {
        pax: false,
        cmp: TarCmp::None,
    });

    /// From the query, as upstream: `?zip` (UTF-8 names), `?zip=dos` (cp437), `?zip=crc`
    /// (cp437 and CRC first), `?zip=utf,crc`; `?tar`, `?tar=pax`, `?tar=gz` / `bz2` / `xz`
    /// with an optional level (`gz:9`, `xz,6`), combinable with pax (`pax,gz`). `tgz` = gz.
    pub fn from_query(zip: Option<&str>, tar: Option<&str>) -> Option<Format> {
        if let Some(z) = zip {
            let z = z.to_ascii_lowercase();
            // upstream: utf8 = "utf" in arg or not arg
            let names = if z.is_empty() || z.contains("utf") {
                ZipNames::Utf8
            } else {
                ZipNames::Cp437
            };
            return Some(Format::Zip(ZipOpts {
                names,
                crc_first: z.contains("crc"),
            }));
        }
        let t = tar?.to_ascii_lowercase();
        let pax = t.contains("pax");
        let rest = t.replace("pax", "");
        let rest = rest.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        let (alg, lv) = match rest.split_once([':', ',']) {
            Some((a, l)) => (a, l.trim().parse::<u32>().ok()),
            None => (rest, None),
        };
        let cmp = match alg {
            "gz" | "tgz" | "gzip" => TarCmp::Gz(lv.unwrap_or(3).min(9)),
            "bz2" | "bzip2" => TarCmp::Bz2(lv.unwrap_or(2).clamp(1, 9)),
            "xz" => TarCmp::Xz(lv.unwrap_or(1).min(9)),
            _ => TarCmp::None,
        };
        Some(Format::Tar(TarOpts { pax, cmp }))
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Zip(_) => "zip",
            Format::Tar(t) => match t.cmp {
                TarCmp::None => "tar",
                TarCmp::Gz(_) => "tar.gz",
                TarCmp::Bz2(_) => "tar.bz2",
                TarCmp::Xz(_) => "tar.xz",
            },
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Format::Zip(_) => "application/zip",
            Format::Tar(t) => match t.cmp {
                TarCmp::None => "application/x-tar",
                TarCmp::Gz(_) => "application/gzip",
                TarCmp::Bz2(_) => "application/x-bzip2",
                TarCmp::Xz(_) => "application/x-xz",
            },
        }
    }
}

/// The folder every entry is put under, as upstream does: unpacking an archive of `/music/` gives
/// a `music/` folder instead of spilling its contents into the current folder. Only built through
/// the constructors, so it is always empty or `/`-joined plain segments (no `..`, no leading `/`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveRoot(String);

impl ArchiveRoot {
    /// No top folder: a selection of names (`POST act=zip files=`), or `?name=` left blank.
    pub fn none() -> ArchiveRoot {
        ArchiveRoot(String::new())
    }

    /// A whole folder: its own name, leading dots stripped (no hidden folder on unpacking);
    /// `top` for the root, or for a name that is only dots.
    pub fn folder(name: &str) -> ArchiveRoot {
        let n = name.trim_start_matches('.');
        ArchiveRoot(if n.is_empty() { "top" } else { n }.to_owned())
    }

    /// `?name=`, the user's choice: upstream's `undot`, i.e. empty, `.` and `..` segments
    /// dropped, so the name can never climb out of the unpacking folder. Blank → none.
    pub fn named(user: &str) -> ArchiveRoot {
        let segs: Vec<&str> = user
            .split(['/', '\\'])
            .filter(|s| !s.is_empty() && *s != "." && *s != "..")
            .collect();
        ArchiveRoot(segs.join("/"))
    }

    /// The entry name for `rel` (relative to the archived folder).
    fn entry(&self, rel: &str) -> String {
        if self.0.is_empty() {
            rel.to_owned()
        } else {
            format!("{}/{rel}", self.0)
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    /// Files that vanished or could not be opened during the walk.
    pub skipped: u64,
}

/// Write `items` as an archive, every entry under `root`. An I/O error from `w` (client gone)
/// ends the write.
pub fn write<W: Write>(
    fmt: Format,
    root: &ArchiveRoot,
    items: impl Iterator<Item = WalkItem>,
    w: W,
) -> io::Result<Stats> {
    let items = items.map(|mut it| {
        it.rel = root.entry(&it.rel);
        it
    });
    match fmt {
        Format::Zip(z) => zipw::write_zip(z, items, w),
        Format::Tar(t) => match t.cmp {
            TarCmp::None => Ok(write_tar(t.pax, items, w)?.stats),
            TarCmp::Gz(lv) => {
                let gz = flate2::write::GzEncoder::new(w, flate2::Compression::new(lv));
                write_tar(t.pax, items, gz)?.finished(|gz| gz.finish().map(drop))
            }
            TarCmp::Bz2(lv) => {
                let bz = bzip2::write::BzEncoder::new(w, bzip2::Compression::new(lv));
                write_tar(t.pax, items, bz)?.finished(|bz| bz.finish().map(drop))
            }
            TarCmp::Xz(lv) => {
                let xz = lzma_rust2::XzWriter::new(w, lzma_rust2::XzOptions::with_preset(lv))?;
                write_tar(t.pax, items, xz)?.finished(|xz| xz.finish().map(drop))
            }
        },
    }
}

/// A tar written into a compressor, which still has to write its trailer.
struct Unfinished<W> {
    stats: Stats,
    inner: W,
}

impl<W> Unfinished<W> {
    fn finished(self, end: impl FnOnce(W) -> io::Result<()>) -> io::Result<Stats> {
        end(self.inner)?;
        Ok(self.stats)
    }
}

pub(crate) fn open(item: &WalkItem, st: &mut Stats) -> Option<File> {
    match item.resolved.open(OpenMode::Read) {
        Ok(f) => Some(f),
        Err(e) => {
            tracing::debug!(rel = item.rel, "archive: skipped: {e}");
            st.skipped += 1;
            None
        }
    }
}

/// The tar itself; the caller finishes a compressor around `w` (see [`Unfinished`]).
fn write_tar<W: Write>(
    pax: bool,
    items: impl Iterator<Item = WalkItem>,
    w: W,
) -> io::Result<Unfinished<W>> {
    let mut t = tar::Builder::new(w);
    let mut st = Stats::default();
    for it in items {
        let mut h = if pax {
            tar::Header::new_ustar()
        } else {
            tar::Header::new_gnu()
        };
        h.set_mtime(
            it.mtime
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        );
        if it.is_dir {
            h.set_entry_type(tar::EntryType::Directory);
            h.set_mode(0o755);
            h.set_size(0);
            let name = format!("{}/", it.rel);
            if pax {
                pax_append(&mut t, &mut h, &name, 0, io::empty())?;
            } else {
                t.append_data(&mut h, name, io::empty())?;
            }
            st.dirs += 1;
            continue;
        }
        let Some(f) = open(&it, &mut st) else {
            continue;
        };
        // The header carries the size up front: a file that changes size while being read is
        // cut or zero-padded to it, so the archive stays well-formed.
        let len = f.metadata().map_or(it.len, |m| m.len());
        h.set_entry_type(tar::EntryType::Regular);
        h.set_mode(0o644);
        let body = ExactLen::new(f, len);
        if pax {
            pax_append(&mut t, &mut h, &it.rel, len, body)?;
        } else {
            h.set_size(len);
            t.append_data(&mut h, &it.rel, body)?;
        }
        st.bytes += len;
        st.files += 1;
    }
    let mut inner = t.into_inner()?;
    inner.flush()?;
    Ok(Unfinished { stats: st, inner })
}

/// ustar's limits: a 100-byte name (plus a 155-byte prefix, split at a `/`), sizes below
/// 8 GiB (11 octal digits). Past them, or for a non-ASCII name, pax records say it instead.
const USTAR_MAX_SIZE: u64 = 0o77777777777;

/// One pax entry: a pax extended header (`path`, `size`) when ustar cannot hold them, then the
/// ustar header (a truncated ASCII name as a fallback for readers without pax) and the data.
fn pax_append<W: Write, R: Read>(
    t: &mut tar::Builder<W>,
    h: &mut tar::Header,
    name: &str,
    size: u64,
    body: R,
) -> io::Result<()> {
    let fits = name.is_ascii() && h.set_path(name).is_ok();
    let mut recs: Vec<(&str, Vec<u8>)> = Vec::new();
    if !fits {
        recs.push(("path", name.as_bytes().to_vec()));
    }
    if size > USTAR_MAX_SIZE {
        recs.push(("size", size.to_string().into_bytes()));
    }
    if !recs.is_empty() {
        t.append_pax_extensions(recs.iter().map(|(k, v)| (*k, v.as_slice())))?;
    }
    if !fits {
        // the fallback name: ASCII, at most 100 bytes, keeping the end (the file name)
        let ascii: String = name
            .chars()
            .map(|c| if c.is_ascii() && c != '\0' { c } else { '_' })
            .collect();
        let tail = &ascii[ascii.len().saturating_sub(100)..];
        if let Some(u) = h.as_ustar_mut() {
            u.prefix.fill(0);
        }
        let raw = &mut h.as_old_mut().name;
        raw.fill(0);
        raw[..tail.len()].copy_from_slice(tail.as_bytes());
    }
    // ustar's size field holds below 8 GiB; above, the pax `size` record is what counts
    h.set_size(size.min(USTAR_MAX_SIZE));
    h.set_cksum();
    t.append(h, body)
}

/// Yields exactly `left` bytes: the inner reader's, then zeros if it ends early.
pub(crate) struct ExactLen<R> {
    inner: R,
    left: u64,
}

impl<R: Read> ExactLen<io::Take<R>> {
    pub(crate) fn new(r: R, len: u64) -> Self {
        ExactLen {
            inner: r.take(len),
            left: len,
        }
    }
}

impl<R: Read> Read for ExactLen<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            return Ok(0);
        }
        let want = buf.len().min(self.left as usize);
        let mut n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            buf[..want].fill(0);
            n = want;
        }
        self.left -= n as u64;
        Ok(n)
    }
}

// ---- browsing inside zip files ----

/// upstream's limit for one `?zget` entry.
pub const ZGET_MAX: u64 = 64 << 20;

#[derive(Debug, thiserror::Error)]
pub enum ZipError {
    #[error("not a valid zip file")]
    NotZip,
    #[error("no such file in archive")]
    NoEntry,
    #[error("entry too large ({0} bytes; limit {ZGET_MAX})")]
    TooLarge(u64),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// One `?zls` entry: upstream sends `fn`; `sz` is added (uncompressed size).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZEntry {
    pub name: String,
    pub size: u64,
}

pub fn zls(f: File) -> Result<Vec<ZEntry>, ZipError> {
    let mut z = zip::ZipArchive::new(f).map_err(|_| ZipError::NotZip)?;
    (0..z.len())
        .map(|i| {
            let e = z.by_index_raw(i).map_err(|_| ZipError::NotZip)?;
            let name = e.name().map_err(|_| ZipError::NotZip)?.into_owned();
            Ok(ZEntry {
                name,
                size: e.size(),
            })
        })
        .collect()
}

/// Declared size of `name`, refusing entries over [`ZGET_MAX`].
pub fn zget_size(f: File, name: &str) -> Result<u64, ZipError> {
    let mut z = zip::ZipArchive::new(f).map_err(|_| ZipError::NotZip)?;
    let e = z.by_name(name).map_err(|_| ZipError::NoEntry)?;
    if e.is_dir() {
        return Err(ZipError::NoEntry);
    }
    if e.size() > ZGET_MAX {
        return Err(ZipError::TooLarge(e.size()));
    }
    Ok(e.size())
}

/// Copy the decompressed entry to `w`, never more than its declared size or [`ZGET_MAX`]
/// (a zip bomb lies about sizes; the cap holds regardless).
pub fn zget<W: Write>(f: File, name: &str, mut w: W) -> Result<u64, ZipError> {
    let mut z = zip::ZipArchive::new(f).map_err(|_| ZipError::NotZip)?;
    let e = z.by_name(name).map_err(|_| ZipError::NoEntry)?;
    let cap = e.size().min(ZGET_MAX);
    let n = io::copy(&mut e.take(cap), &mut w)?;
    w.flush()?;
    Ok(n)
}

mod zipw;

#[cfg(test)]
mod tests;

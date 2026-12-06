//! Sharing the data of identical files that are already on disk (an admin action, `?dedupe`).
//!
//! The index knows every file's content hash, so duplicates are found with one query, without
//! reading anything. Sharing them uses the kernel's FIDEDUPERANGE (btrfs, xfs): the kernel
//! compares the two ranges byte by byte under its own locks and only then points the copy at the
//! original's extents. So a file changed since it was hashed, or a hash collision, can never lose
//! data — the kernel just answers "differs" and nothing happens. Afterwards both files still exist
//! and stay independent (copy-on-write: editing one never changes the other); only the disk space
//! is shared. Unlike hardlinks (one file, two names) or symlinks (break when the original goes).
//!
//! Manners of every indexer pass: its disk's thread (SCHED_IDLE), slowed while people browse,
//! paused for uploads, progress in the panel. The kernel reads both files to compare them, so a
//! run costs about twice the duplicate bytes in reads.
//!
//! Scope: duplicates within one volume's index (one filesystem); files of at least [`MIN_SIZE`]
//! (smaller ones may live inline in btrfs metadata, and sharing them saves nothing).

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;

use cap_std::fs::Dir;
use rusqlite::Connection;

use crate::hash::Progress;
use crate::scan::{Ctl, Job, ScanError, ScanState, join};
use fp_log::human;

/// Files smaller than this are left alone.
pub(crate) const MIN_SIZE: i64 = 128 << 10;
/// Bytes per ioctl: btrfs dedupes at most 16 MiB per call (BTRFS_MAX_DEDUPE_LEN).
const STEP: u64 = 16 << 20;

/// Duplicates the index can see: (groups, extra copies, bytes those copies take).
pub(crate) fn estimate(c: &Connection) -> (u64, u64, u64) {
    c.query_row(
        "SELECT count(*), coalesce(sum(n - 1), 0), coalesce(sum((n - 1) * size), 0) FROM
           (SELECT size, count(*) AS n FROM files
             WHERE hash IS NOT NULL AND size >= ?1 GROUP BY hash, size HAVING n > 1)",
        [MIN_SIZE],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )
    .map_or((0, 0, 0), |(g, n, b)| {
        (g.max(0) as u64, n.max(0) as u64, b.max(0) as u64)
    })
}

/// What one run did, for the log and the panel.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct DedupeResult {
    /// Unix seconds the run ended.
    pub at: i64,
    pub files_shared: u64,
    pub bytes_shared: u64,
    /// The kernel found different bytes (the file changed since it was hashed).
    pub differed: u64,
    /// Could not be opened, other filesystem, or the filesystem cannot share (ext4).
    pub skipped: u64,
}

pub(crate) fn dedupe_pass(
    ctl: &Ctl,
    job: &Job,
    c: &Connection,
    root: &Dir,
) -> Result<(), ScanError> {
    ctl.set(&job.label, |s| s.state = ScanState::Deduping);
    let (groups, copies, bytes) = estimate(c);
    tracing::info!(
        "index {}: sharing the data of {copies} duplicate files in {groups} groups ({}), \
         kernel-verified (FIDEDUPERANGE)",
        job.label,
        human::bytes(bytes)
    );
    let progress = Progress::new(ctl, "sharing duplicates", &job.label, copies, bytes);
    // every file of every duplicate group, group by group; the first of a group is kept as is
    let mut st = c.prepare(
        "SELECT f.size, f.dir, f.name, f.mtime, f.ino, f.hash FROM files f
           JOIN (SELECT hash, size FROM files WHERE hash IS NOT NULL AND size >= ?1
                  GROUP BY hash, size HAVING count(*) > 1) d
             ON f.hash = d.hash AND f.size = d.size
          ORDER BY f.hash, f.size, f.id",
    )?;
    let rows = st.query_map([MIN_SIZE], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, String>(5)?,
        ))
    })?;
    let mut res = DedupeResult::default();
    // the current group's original: (hash, size, open file, device)
    let mut keep: Option<(String, i64, File, u64)> = None;
    for row in rows {
        let (size, dir, name, mtime, ino, hash) = row?;
        ctl.checkpoint()?;
        let rel = join(&dir, &name);
        // opened beneath the volume root (cap-std): a symlink swapped in cannot point outside
        let Some(file) = open_as_indexed(root, &rel, size, mtime, ino) else {
            res.skipped += 1;
            progress.done(0);
            continue;
        };
        let dev = file.metadata().map(|m| m.dev()).unwrap_or(0);
        match &keep {
            Some((h, s, src, sdev)) if *h == hash && *s == size => {
                if *sdev != dev {
                    res.skipped += 1;
                } else {
                    match dedupe(src, &file, size as u64) {
                        Ok(Outcome::Shared) => {
                            res.files_shared += 1;
                            res.bytes_shared += size as u64;
                        }
                        Ok(Outcome::Differs) => {
                            res.differed += 1;
                            tracing::warn!(
                                "index {}: /{rel} differs from its duplicate after all (changed \
                                 since hashed?); left alone",
                                job.label
                            );
                        }
                        Err(e) => {
                            res.skipped += 1;
                            tracing::debug!(vol = job.label, rel, "dedupe: {e}");
                        }
                    }
                }
                progress.done(size as u64);
            }
            // first of a new group: the original everything else in it will share
            _ => keep = Some((hash, size, file, dev)),
        }
    }
    res.at = crate::scan::now_secs();
    tracing::info!(
        "index {}: shared {} files ({}); {} differed, {} skipped",
        job.label,
        res.files_shared,
        human::bytes(res.bytes_shared),
        res.differed,
        res.skipped
    );
    ctl.set(&job.label, |s| s.dedupe = Some(res));
    Ok(())
}

/// The file at `rel`, if it still is the one the index describes (size, mtime, inode).
fn open_as_indexed(root: &Dir, rel: &str, size: i64, mtime: i64, ino: i64) -> Option<File> {
    let f = root.open(rel).ok()?.into_std();
    let m = f.metadata().ok()?;
    (m.len() as i64 == size && m.mtime() == mtime && m.ino() as i64 == ino).then_some(f)
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Shared,
    Differs,
}

/// `struct file_dedupe_range` with exactly one `file_dedupe_range_info` (linux/fs.h); the
/// kernel's flexible array, laid out for one destination.
#[repr(C)]
struct DedupeArg {
    src_offset: u64,
    src_length: u64,
    dest_count: u16,
    reserved1: u16,
    reserved2: u32,
    dest_fd: i64,
    dest_offset: u64,
    bytes_deduped: u64,
    status: i32,
    reserved: u32,
}
// header 24 bytes + one info of 32: the ABI (checked against linux-raw-sys's layout)
const _: () = assert!(std::mem::size_of::<DedupeArg>() == 24 + 32);

/// `FIDEDUPERANGE` = _IOWR(0x94, 54, struct file_dedupe_range) (linux-raw-sys: 3222836278).
const FIDEDUPERANGE: u64 = 0xC018_9436;
const FILE_DEDUPE_RANGE_DIFFERS: i32 = 1;

/// Share `dst`'s data with `src`'s, `len` bytes from the start, in kernel-verified steps.
fn dedupe(src: &File, dst: &File, len: u64) -> io::Result<Outcome> {
    let mut off = 0u64;
    while off < len {
        let mut arg = DedupeArg {
            src_offset: off,
            src_length: STEP.min(len - off),
            dest_count: 1,
            reserved1: 0,
            reserved2: 0,
            dest_fd: i64::from(dst.as_raw_fd()),
            dest_offset: off,
            bytes_deduped: 0,
            status: 0,
            reserved: 0,
        };
        // SAFETY: FIDEDUPERANGE reads and writes exactly one `file_dedupe_range` followed by
        // `dest_count` (= 1) infos, which is `DedupeArg`'s layout (size asserted above); both
        // fds are open for the whole call; the kernel compares the bytes itself and changes no
        // data, only which extents the destination points at.
        #[allow(unsafe_code)]
        let r = unsafe { libc::ioctl(src.as_raw_fd(), FIDEDUPERANGE as _, &mut arg) };
        if r < 0 {
            return Err(io::Error::last_os_error());
        }
        match arg.status {
            0 => {}
            FILE_DEDUPE_RANGE_DIFFERS => return Ok(Outcome::Differs),
            e => return Err(io::Error::from_raw_os_error(-e)),
        }
        if arg.bytes_deduped == 0 {
            return Err(io::Error::other("the kernel shared nothing (no progress)"));
        }
        off += arg.bytes_deduped;
    }
    Ok(Outcome::Shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a filesystem that can share (btrfs/xfs) equal files are shared and different ones are
    /// refused by the kernel; elsewhere (ext4, tmpfs) the ioctl answers EOPNOTSUPP/EINVAL —
    /// never a wrong answer. The test machine's /tmp decides which half runs.
    #[test]
    fn kernel_verifies_before_sharing() {
        let d = tempfile::tempdir().unwrap();
        let data: Vec<u8> = (0..(1u32 << 20)).map(|i| (i * 31 % 251) as u8).collect();
        let mut other = data.clone();
        other[123_456] ^= 1;
        let (a, b, c) = (d.path().join("a"), d.path().join("b"), d.path().join("c"));
        std::fs::write(&a, &data).unwrap();
        std::fs::write(&b, &data).unwrap();
        std::fs::write(&c, &other).unwrap();
        let open = |p: &std::path::Path| File::open(p).unwrap();
        match dedupe(&open(&a), &open(&b), data.len() as u64) {
            Ok(o) => {
                assert_eq!(o, Outcome::Shared);
                assert_eq!(
                    dedupe(&open(&a), &open(&c), data.len() as u64).unwrap(),
                    Outcome::Differs,
                    "one flipped bit must be refused"
                );
                assert_eq!(std::fs::read(&b).unwrap(), data, "content unchanged");
            }
            Err(e) => eprintln!("filesystem cannot share ({e}); only the error path ran"),
        }
    }
}

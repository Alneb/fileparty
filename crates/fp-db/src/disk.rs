//! What kind of disk a volume lives on, so the hasher can pick a sane number of readers.
//!
//! Why it matters: several threads each streaming a different file make a spinning disk seek
//! between them on every request — throughput collapses and every directory listing queues
//! behind the hash reads (seen live on the reference deployment, 2026-12-06: 4 readers per USB HDD, IO pressure
//! 88 %, browsing visibly slower than copyparty). Solid-state disks are fine with parallel reads.
//!
//! Detection is shape-based, never a list of device names:
//! 1. the volume's `st_dev` as a real block device: `/sys/dev/block/MAJ:MIN/queue/rotational`
//!    (a partition has no `queue/`; its parent disk does);
//! 2. otherwise (btrfs, overlay and FUSE use anonymous device numbers `0:N`): the mount that
//!    holds the volume, from `/proc/self/mountinfo`; a `/dev/...` source is looked up in
//!    `/sys/class/block/<name>`; a FUSE source that is a directory (gocryptfs, mergerfs-like
//!    stacking) is followed to the disk under it, a few levels deep at most;
//! 3. anything else is [`DiskKind::Unknown`], which the hasher treats like a spinning disk:
//!    a slow background hash costs little, a thrashing disk costs every user.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskKind {
    /// SSD / NVMe: parallel readers help.
    Solid,
    /// HDD: one reader at a time.
    Spinning,
    /// Could not tell (no sysfs in the container, network filesystem, ...).
    Unknown,
}

impl DiskKind {
    pub fn describe(self) -> &'static str {
        match self {
            DiskKind::Solid => "solid-state disk",
            DiskKind::Spinning => "spinning disk",
            DiskKind::Unknown => "unknown disk kind (treated as spinning)",
        }
    }
}

/// How deep FUSE-over-directory stacking is followed.
const MAX_HOPS: usize = 4;

/// The kind of disk `path` is stored on.
pub fn disk_kind(path: &Path) -> DiskKind {
    kind_at(path, 0)
}

fn kind_at(path: &Path, hop: usize) -> DiskKind {
    let Ok(md) = std::fs::metadata(path) else {
        return DiskKind::Unknown;
    };
    let (maj, min) = (rustix::fs::major(md.dev()), rustix::fs::minor(md.dev()));
    if maj != 0
        && let Some(k) = rotational_of(&PathBuf::from(format!("/sys/dev/block/{maj}:{min}")))
    {
        return k;
    }
    let Ok(info) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return DiskKind::Unknown;
    };
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let Some(source) = mount_source(&info, &real) else {
        return DiskKind::Unknown;
    };
    if let Some(dev) = source.strip_prefix("/dev/") {
        return block_kind(dev).unwrap_or(DiskKind::Unknown);
    }
    // FUSE over a directory (gocryptfs's cipher dir): the disk under that directory
    let src = Path::new(&source);
    if hop < MAX_HOPS && src.is_absolute() && src.is_dir() && src != real {
        return kind_at(src, hop + 1);
    }
    DiskKind::Unknown
}

/// `/dev/<dev>` (e.g. `sdb1`, `mapper/x`, `nvme0n1p4`) through `/sys/class/block`.
fn block_kind(dev: &str) -> Option<DiskKind> {
    let name = Path::new(dev).file_name()?.to_str()?.to_owned();
    if let Some(k) = rotational_of(&Path::new("/sys/class/block").join(&name)) {
        return Some(k);
    }
    // /dev/mapper/x is a symlink to /dev/dm-N, when /dev is visible
    let target = std::fs::canonicalize(Path::new("/dev").join(dev)).ok()?;
    let name = target.file_name()?.to_str()?;
    rotational_of(&Path::new("/sys/class/block").join(name))
}

/// Reads `queue/rotational` of a sysfs block-device dir, or of its parent for a partition.
fn rotational_of(sys: &Path) -> Option<DiskKind> {
    let dir = std::fs::canonicalize(sys).ok()?;
    [
        dir.join("queue/rotational"),
        dir.join("../queue/rotational"),
    ]
    .iter()
    .find_map(|f| std::fs::read_to_string(f).ok())
    .and_then(|s| match s.trim() {
        "0" => Some(DiskKind::Solid),
        "1" => Some(DiskKind::Spinning),
        _ => None,
    })
}

/// The mount source (field after the fs type) of the deepest mount point containing `path`.
fn mount_source(mountinfo: &str, path: &Path) -> Option<String> {
    mountinfo
        .lines()
        .filter_map(|l| {
            // "id parent maj:min root mountpoint opts [optional...] - fstype source superopts"
            let (pre, post) = l.split_once(" - ")?;
            let mp = unescape(pre.split(' ').nth(4)?);
            let source = unescape(post.split(' ').nth(1)?);
            path.starts_with(&mp).then_some((mp.len(), source))
        })
        // later lines win ties: a mount on top of another at the same point hides it
        .fold(None, |best: Option<(usize, String)>, (n, s)| match best {
            Some((b, _)) if b > n => best,
            _ => Some((n, s)),
        })
        .map(|(_, s)| s)
}

/// mountinfo escapes space, tab, newline and backslash as `\ooo`.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && let Ok(v) =
                u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 4]).unwrap_or("x"), 8)
        {
            out.push(v);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real lines from the reference deployment's container (2026-12-06), trimmed.
    const INFO: &str = "\
13402 1 0:61 / / rw - overlay overlay rw
13242 13402 0:59 / /w/hdd2 rw,noatime,idmapped shared:2215 - btrfs /dev/sdc1 rw,compress=zstd:3
13252 13242 0:830 / /w/hdd2/ZIPs/cache/70d3a223 rw,nosuid shared:5203 - fuse.gocryptfs /media/hdd2/ZIPs/cache/0f80f124 rw
13283 13402 0:60 /media /w/ssd rw,noatime,idmapped shared:218 - btrfs /dev/nvme0n1p4 rw,ssd
13290 13402 0:62 / /w/with\\040space rw - btrfs /dev/sdb1 rw
";

    #[test]
    fn deepest_mount_wins() {
        let src = |p: &str| mount_source(INFO, Path::new(p));
        assert_eq!(src("/w/hdd2/movies/a.mkv").as_deref(), Some("/dev/sdc1"));
        assert_eq!(
            src("/w/hdd2/ZIPs/cache/70d3a223/x").as_deref(),
            Some("/media/hdd2/ZIPs/cache/0f80f124")
        );
        assert_eq!(src("/w/ssd").as_deref(), Some("/dev/nvme0n1p4"));
        assert_eq!(src("/w/with space/f").as_deref(), Some("/dev/sdb1"));
        // a sibling with a common string prefix is not a parent
        assert_eq!(src("/w/hdd22").as_deref(), Some("overlay"));
    }

    #[test]
    fn unknown_paths_do_not_panic() {
        assert_eq!(
            disk_kind(Path::new("/nonexistent/fp-test")),
            DiskKind::Unknown
        );
        let _ = disk_kind(Path::new("/")); // whatever this machine is; must not fail
    }
}

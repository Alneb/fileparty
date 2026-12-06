//! The listing's "X free of Y" (upstream's `srv_info` disk line) and WebDAV's quota: the free
//! space of the filesystem holding a folder, as far as the viewer may see it (`du_who`).
//!
//! With `vmaxb` the volume's own cap is the total, and free is what the cap leaves (the index
//! totals; without an index only the disk). The folder is measured through its open handle
//! (`fstatvfs`), so a disk mounted inside a volume reports its own space.

use fp_config::Perms;
use fp_vfs::Resolved;

/// Bytes `(free, total)`; `None` when the viewer may not see it or the disk cannot say.
pub fn of(r: &Resolved, signed_in: bool) -> Option<(u64, u64)> {
    let p = r.perms;
    let allowed = r.vol.flags.du_who.allows(
        p.contains(Perms::READ),
        p.contains(Perms::WRITE),
        p.contains(Perms::ADMIN),
        signed_in,
    );
    if !allowed {
        return None;
    }
    let dir = r.open_dir().ok()?;
    let s = rustix::fs::fstatvfs(&dir)
        .map_err(|e| tracing::debug!("statvfs {}: {e}", r.vol.vpath))
        .ok()?;
    let (mut free, mut total) = (s.f_bavail * s.f_frsize, s.f_blocks * s.f_frsize);
    if total == 0 {
        return None; // a pseudo filesystem
    }
    if let Some(cap) = r.vol.flags.limits.vol_bytes {
        total = cap;
        free = free.min(cap.saturating_sub(used(r).unwrap_or(0)));
    }
    Some((free, total))
}

/// The permissions the listing advertises: the viewer's own, minus write/move/delete when the
/// folder's filesystem is mounted read-only (a soak test that mounts every pool `ro` while the
/// config grants `A`: the UI offered upload, new folder and delete that could only fail).
/// Display only: the kernel refuses those writes either way, and a folder that is a separate
/// writable mount inside a read-only volume keeps its perms (measured through its own handle).
pub fn writable_perms(r: &Resolved) -> Perms {
    let ro = r
        .open_dir()
        .ok()
        .and_then(|d| rustix::fs::fstatvfs(&d).ok())
        .is_some_and(|s| s.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY));
    if ro {
        r.perms - (Perms::WRITE | Perms::MOVE | Perms::DELETE)
    } else {
        r.perms
    }
}

/// The volume's indexed bytes (its root folder's total), when it has an index.
fn used(r: &Resolved) -> Option<u64> {
    let vol = &r.vol;
    if !vol.flags.index {
        return None;
    }
    let c = fp_db::read_pool::checkout(&fp_db::vol_db_path(vol))?;
    fp_db::root_totals(&c)
        .ok()
        .flatten()
        .map(|(bytes, _)| bytes)
}

/// `"1.5 TiB free of 3.6 TiB"`.
pub fn line(free: u64, total: u64) -> String {
    use crate::ls_text::humansize;
    format!(
        "{} free of {}",
        humansize(free, false),
        humansize(total, false)
    )
}

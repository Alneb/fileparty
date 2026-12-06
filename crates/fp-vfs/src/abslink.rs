//! Absolute symlinks that point back inside the jail.
//!
//! `openat2(RESOLVE_BENEATH)` (and cap-std's checked fallback) refuses every *absolute* symlink,
//! even one that lands inside the volume: `/w/hdd2/YouTube_symlinks/ch/v.mkv → /w/hdd2/YT/ch/v.mkv`.
//! Tools that build link farms (Tube Archivist, *arr, Jellyfin helpers) write absolute links, so
//! on a real server a whole folder of 27 231 files was invisible while upstream copyparty served it
//! (session 008).
//!
//! The fix keeps containment intact: when a contained open fails, walk the path one component
//! at a time; at the first absolute symlink whose target, normalised *lexically*, starts with
//! the jail's own absolute path, swap the prefix for the jail-relative remainder and try the
//! beneath open again. The retry is still `RESOLVE_BENEATH`, so anything that would escape
//! (a target outside the jail, `..` climbing out, a later symlink pointing elsewhere) still
//! fails. At most [`MAX_HOPS`] rewrites per open, against link loops.

use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};

use cap_std::fs::Dir;

/// Rewrites per open: enough for a link to a link, small enough that a loop stops at once.
pub(crate) const MAX_HOPS: usize = 8;

/// The jail's absolute path as written in the config, and canonicalised (the volume root may be
/// reached through a symlink itself, and a link may have been written with either spelling).
pub(crate) fn jail_prefixes(jail: &Path) -> Vec<PathBuf> {
    let mut v = vec![normalise(jail)];
    if let Ok(c) = jail.canonicalize()
        && !v.contains(&c)
    {
        v.push(c);
    }
    v
}

/// `local` (relative to `root`) with its first absolute, jail-internal symlink replaced by the
/// jail-relative target. `None`: no such link on the path (the original error stands).
pub(crate) fn rewrite_once(root: &Dir, prefixes: &[PathBuf], local: &Path) -> Option<PathBuf> {
    let parts: Vec<Component> = local.components().collect();
    let mut prefix = PathBuf::new();
    for (i, c) in parts.iter().enumerate() {
        prefix.push(c.as_os_str());
        let Some(target) = read_link_raw(root, &prefix) else {
            continue; // not a symlink (or not there)
        };
        if !target.is_absolute() {
            continue;
        }
        let target = normalise(&target);
        let inner = prefixes.iter().find_map(|p| target.strip_prefix(p).ok())?;
        let mut out = inner.to_path_buf();
        for rest in &parts[i + 1..] {
            out.push(rest.as_os_str());
        }
        if out.as_os_str().is_empty() {
            out.push(".");
        }
        return Some(out);
    }
    None
}

/// The raw target of the symlink at `path` (relative to `root`). cap-std's `read_link` refuses
/// absolute targets, so the parent is opened beneath `root` and read with `readlinkat`.
fn read_link_raw(root: &Dir, path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let dir;
    let at = match parent {
        Some(p) => {
            dir = root.open_dir(p).ok()?;
            &dir
        }
        None => root,
    };
    let t = rustix::fs::readlinkat(at, name, Vec::new()).ok()?;
    Some(PathBuf::from(std::ffi::OsString::from_vec(t.into_bytes())))
}

/// Run `op` on `local`; if it fails, retry it through jail-internal absolute links.
pub(crate) fn with_abs_links<T>(
    root: &Dir,
    jail: &Path,
    local: &Path,
    mut op: impl FnMut(&Path) -> io::Result<T>,
) -> io::Result<T> {
    let first = match op(local) {
        Ok(v) => return Ok(v),
        Err(e) => e,
    };
    // Only cap-std's escape refusal can be an absolute symlink (it maps the kernel's EXDEV to
    // PermissionDenied). A missing file or any other error cannot be fixed by rewriting, and
    // paying a canonicalize plus a component-by-component walk on every 404 is an easy
    // unauthenticated amplifier.
    if first.kind() != io::ErrorKind::PermissionDenied {
        return Err(first);
    }
    let prefixes = jail_prefixes(jail);
    let mut cur = local.to_path_buf();
    for _ in 0..MAX_HOPS {
        let Some(next) = rewrite_once(root, &prefixes, &cur) else {
            return Err(first);
        };
        match op(&next) {
            Ok(v) => return Ok(v),
            Err(_) => cur = next,
        }
    }
    Err(first)
}

/// Lexical normalisation of an absolute path: drop `.`, apply `..` (never above `/`). Lexical
/// on purpose: the result only picks the jail-relative path; the beneath open that follows is
/// what decides whether it really stays inside.
fn normalise(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalise_is_lexical_and_stops_at_root() {
        assert_eq!(
            normalise(Path::new("/w/hdd2/./a/../b")),
            Path::new("/w/hdd2/b")
        );
        assert_eq!(normalise(Path::new("/../../etc")), Path::new("/etc"));
    }
}

//! Recursive walk in *virtual* path space (archives, later recursive copy/delete and search).
//!
//! Walking vpaths instead of a filesystem tree means every folder is re-resolved, so permissions,
//! dotfile rules and volume boundaries apply at every level (a sub-volume the identity cannot
//! read is skipped; one it can read is included), and containment is cap-std's as for any open.
//! Symlinked folders are listed but not descended into: inside a volume they can form loops,
//! and their content is reachable by its real path anyway.

use std::time::SystemTime;

use crate::{Identity, Perms, Resolved, VPath, Vfs};

/// Upper bound on folder depth (a guard; real trees are far shallower).
const MAX_DEPTH: usize = 128;

#[derive(Debug)]
pub struct WalkItem {
    /// Relative to the walk's root, `/`-separated.
    pub rel: String,
    pub is_dir: bool,
    pub len: u64,
    pub mtime: SystemTime,
    /// For files: where to open them.
    pub resolved: Resolved,
}

/// Depth-first, entries of each folder sorted by name; folders are yielded before their content.
pub struct Walker<'a> {
    vfs: &'a Vfs,
    id: &'a Identity,
    dots: bool,
    /// (vpath of folder, rel prefix, depth)
    stack: Vec<(VPath, String, usize)>,
    pending: std::vec::IntoIter<WalkItem>,
    /// Folders refused or unreadable along the way (for the log).
    pub skipped: usize,
    /// Only these names at the top level (a selection, `act=zip files=`).
    only: Option<std::collections::HashSet<String>>,
}

impl<'a> Walker<'a> {
    /// `dots`: include dotfiles where the identity has `.`.
    pub fn new(vfs: &'a Vfs, id: &'a Identity, root: VPath, dots: bool) -> Walker<'a> {
        Walker {
            vfs,
            id,
            dots,
            stack: vec![(root, String::new(), 0)],
            pending: Vec::new().into_iter(),
            skipped: 0,
            only: None,
        }
    }

    /// Restrict the top level to `names` (others are neither yielded nor descended into).
    pub fn only(mut self, names: impl IntoIterator<Item = String>) -> Walker<'a> {
        self.only = Some(names.into_iter().collect());
        self
    }

    fn expand(&mut self, vp: VPath, prefix: String, depth: usize) -> Vec<WalkItem> {
        let Ok(r) = self.vfs.resolve(&vp, self.id, Perms::READ) else {
            self.skipped += 1;
            return Vec::new();
        };
        let Ok(listing) = r.list() else {
            self.skipped += 1;
            return Vec::new();
        };
        self.skipped += listing.skipped;
        let show_dots = self.dots && r.perms.contains(Perms::DOT);
        let mut entries: Vec<_> = listing
            .entries
            .into_iter()
            .filter(|e| show_dots || !e.name.starts_with('.'))
            .collect();
        let mut mounts = self.vfs.mount_children(&vp, self.id);
        entries.retain(|e| !mounts.contains_key(&e.name));
        if let (0, Some(only)) = (depth, &self.only) {
            entries.retain(|e| only.contains(&e.name));
            mounts.retain(|n, _| only.contains(n));
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));

        let mut out = Vec::new();
        let mut subdirs = Vec::new();
        for e in entries {
            let Ok(child) = vp.join(&e.name) else {
                continue;
            };
            let rel = if prefix.is_empty() {
                e.name.clone()
            } else {
                format!("{prefix}/{}", e.name)
            };
            if e.is_dir && (e.is_symlink || depth + 1 >= MAX_DEPTH) {
                self.skipped += 1;
                continue;
            }
            let Ok(res) = self.vfs.resolve(&child, self.id, Perms::empty()) else {
                continue;
            };
            if e.is_dir {
                subdirs.push((child, rel.clone()));
            }
            out.push(WalkItem {
                rel,
                is_dir: e.is_dir,
                len: if e.is_dir { 0 } else { e.len },
                mtime: e.mtime,
                resolved: res,
            });
        }
        for (name, vol) in mounts {
            let Ok(child) = vp.join(&name) else { continue };
            let Ok(res) = self.vfs.resolve(&child, self.id, Perms::READ) else {
                continue;
            };
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let mtime = std::fs::metadata(&vol.root)
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            subdirs.push((child, rel.clone()));
            out.push(WalkItem {
                rel,
                is_dir: true,
                len: 0,
                mtime,
                resolved: res,
            });
        }
        // Depth-first: push in reverse so the first folder is expanded next.
        for (child, rel) in subdirs.into_iter().rev() {
            self.stack.push((child, rel, depth + 1));
        }
        out
    }
}

impl Iterator for Walker<'_> {
    type Item = WalkItem;

    fn next(&mut self) -> Option<WalkItem> {
        loop {
            if let Some(it) = self.pending.next() {
                return Some(it);
            }
            let (vp, prefix, depth) = self.stack.pop()?;
            self.pending = self.expand(vp, prefix, depth).into_iter();
        }
    }
}

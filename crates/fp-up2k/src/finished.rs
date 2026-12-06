//! Finished uploads remembered in memory, for volumes **without an index** (upstream keeps them
//! in its registry marked `done`, up to `--reg-cap`).
//!
//! Why: an up2k client handshakes once more after its last chunk to confirm the upload. With
//! an index the confirmation finds the file there (dedup's "the target itself" case); without
//! one, the finished job was simply gone, so the confirmation looked like a new upload of a
//! duplicate and got a renamed copy (`name-<time>-<ip>.ext`), again and again until the client
//! gave up and fell back to a plain POST. One browser upload left eight files (session 006).
//!
//! An entry is trusted only while the disk agrees (same size, mtime and inode as when it was
//! put in place); otherwise it is forgotten and the handshake is a new upload.

use std::collections::{HashMap, VecDeque};

use cap_std::fs::MetadataExt as _;
use fp_vfs::Resolved;

use crate::{JobKey, Reply};

/// Upstream's `--reg-cap` default: finished uploads kept per server (~1 MiB RAM per 600).
pub const CAP: usize = 38_400;

/// One finished upload: where it went and what the disk looked like then.
#[derive(Debug, Clone)]
pub struct Done {
    pub dir: String,
    /// Final name, and the name the client asked for (they differ after a rename).
    pub name: String,
    pub req_name: String,
    pub size: u64,
    pub lmod: i64,
    pub ino: u64,
}

/// Bounded map, oldest dropped first.
#[derive(Default)]
pub struct Finished {
    map: HashMap<JobKey, Done>,
    order: VecDeque<JobKey>,
}

impl Finished {
    pub fn insert(&mut self, key: JobKey, done: Done) {
        if self.map.insert(key.clone(), done).is_none() {
            self.order.push_back(key);
        }
        while self.map.len() > CAP {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&old);
        }
    }

    /// The confirmation reply when `key` finished at this very target (`dir` + the client's
    /// name) and the file is still the one written. `None` = treat the handshake as new (a
    /// different target, or the file changed / is gone, which also forgets the entry).
    pub fn confirm(
        &mut self,
        key: &JobKey,
        folder: &Resolved,
        dir: &str,
        name: &str,
        purl: &str,
    ) -> Option<Reply> {
        let d = self.map.get(key)?;
        if d.dir != dir || (d.name != name && d.req_name != name) {
            return None;
        }
        let same = folder
            .open_dir()
            .and_then(|h| h.metadata(&d.name))
            .is_ok_and(|m| {
                m.is_file() && m.len() == d.size && m.mtime() == d.lmod && m.ino() == d.ino
            });
        if !same {
            self.map.remove(key);
            self.order.retain(|k| k != key);
            return None;
        }
        Some(Reply {
            name: d.name.clone(),
            purl: purl.to_owned(),
            size: d.size,
            lmod: d.lmod,
            sprs: true,
            hash: Vec::new(),
            dwrk: key.1.as_str().to_owned(),
            wark: key.1.as_str().to_owned(),
        })
    }
}

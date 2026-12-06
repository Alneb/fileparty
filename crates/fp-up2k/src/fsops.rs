//! Delete, move, copy, and unpost (an uploader deleting their own recent upload).
//!
//! - Every path comes in as a [`Resolved`] the HTTP layer checked for the right permission.
//! - Folders that hold another volume or a hist folder are refused for delete and move
//!   ([`Vfs::has_volume_below`]): the caller's permission on this volume says nothing about them.
//!   Copy walks in vpath space instead, so every level is checked on its own.
//! - Renames never replace by accident (`renameat2(RENAME_NOREPLACE)`): an existing target is
//!   an error unless the caller passes [`Existing::Replace`] (WebDAV `Overwrite: T`). Then a
//!   file is renamed over the old one in one step (readers see the old or the new file, never
//!   neither); a folder target is deleted first, as RFC 4918 9.9.3 says. Upstream always
//!   deletes first, then renames.
//! - A move across filesystems falls back to copy + delete; within one, a folder moves in one
//!   rename (upstream moves folders file by file).
//! - Index rows follow: renamed in place, or carried to the other volume's index with their
//!   hash and uploader.

use std::io;
use std::time::Duration;

use cap_std::fs::{Dir, OpenOptions};
use fp_vfs::{Identity, OpenMode, Resolved, VPath, Vfs, Walker};
use rustix::fs::RenameFlags;

use crate::{Result, Up2k, Up2kError, Uploader, join, now};

/// What `mv`/`cp` do when the target exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Existing {
    /// An error ("target file exists"); the default for every non-WebDAV caller.
    Refuse,
    /// Replace it. The caller must have checked `d` on the target.
    Replace,
}

/// What a delete did (upstream's reply: "deleted N files (and a/b folders)").
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Removed {
    pub files: u64,
    pub dirs: u64,
    /// Folders that could not be removed (not empty after a limit, or an error).
    pub dirs_left: u64,
}

impl Removed {
    pub fn add(&mut self, o: Removed) {
        self.files += o.files;
        self.dirs += o.dirs;
        self.dirs_left += o.dirs_left;
    }

    pub fn message(&self) -> String {
        format!(
            "deleted {} files (and {}/{} folders)",
            self.files,
            self.dirs,
            self.dirs + self.dirs_left
        )
    }
}

fn exists_err(what: &str) -> Up2kError {
    Up2kError::invalid(format!("{what}: target file exists"))
}

fn not_found() -> Up2kError {
    Up2kError::Io(io::Error::new(
        io::ErrorKind::NotFound,
        "file not found on disk (already deleted?)",
    ))
}

/// The parent folder (opened) and the name; the volume root itself has none.
fn parent_of(r: &Resolved, what: &str) -> Result<(Resolved, Dir, String)> {
    let (p, name) = r
        .split_last()
        .ok_or_else(|| Up2kError::invalid(format!("{what}: cannot {what} a mountpoint")))?;
    let name = name.to_owned();
    let dir = p.open_dir()?;
    Ok((p, dir, name))
}

/// Recursively remove `name` in `dir` (not following symlinks), at most `lim` files.
fn rm_tree(dir: &Dir, name: &str, lim: &mut Option<u64>, out: &mut Removed) -> io::Result<()> {
    let sub = dir.open_dir(name)?;
    for e in sub.entries()? {
        let e = e?;
        let n = e.file_name();
        let Some(n) = n.to_str() else {
            out.dirs_left += 1; // not addressable; leave it (the folder stays)
            continue;
        };
        if e.file_type()?.is_dir() {
            rm_tree(&sub, n, lim, out)?;
        } else {
            if let Some(l) = lim {
                if *l == 0 {
                    continue;
                }
                *l -= 1;
            }
            sub.remove_file(n)?;
            out.files += 1;
        }
    }
    match dir.remove_dir(name) {
        Ok(()) => out.dirs += 1,
        Err(_) => out.dirs_left += 1,
    }
    Ok(())
}

/// Copy a regular file between two folders through a `.PARTIAL`, keeping its mtime. With
/// `replace`, the finished copy is renamed over an existing `dname`.
fn copy_file(src: &mut std::fs::File, ddir: &Dir, dname: &str, replace: bool) -> io::Result<u64> {
    let tmp = format!("{dname}.PARTIAL");
    let mut to = ddir
        .open_with(&tmp, OpenOptions::new().write(true).create_new(true))?
        .into_std();
    let res = (|| {
        let n = io::copy(src, &mut to)?;
        if let Ok(t) = src.metadata().and_then(|m| m.modified()) {
            to.set_times(std::fs::FileTimes::new().set_modified(t))?;
        }
        rustix::fs::renameat_with(ddir, &tmp, ddir, dname, rename_flags(replace))?;
        Ok(n)
    })();
    if res.is_err() {
        let _ = ddir.remove_file(&tmp);
    }
    res
}

/// Copy a whole tree between folders (a move across filesystems). Symlinks are skipped.
fn copy_tree(sdir: &Dir, ddir: &Dir) -> io::Result<()> {
    for e in sdir.entries()? {
        let e = e?;
        let n = e.file_name();
        let Some(n) = n.to_str() else { continue };
        let ft = e.file_type()?;
        if ft.is_dir() {
            ddir.create_dir(n)?;
            copy_tree(&sdir.open_dir(n)?, &ddir.open_dir(n)?)?;
        } else if ft.is_file() {
            copy_file(&mut sdir.open(n)?.into_std(), ddir, n, false)?;
        }
    }
    Ok(())
}

fn rename_flags(replace: bool) -> RenameFlags {
    if replace {
        RenameFlags::empty()
    } else {
        RenameFlags::NOREPLACE
    }
}

impl Up2k {
    /// Deal with an existing target before a move or copy. Returns whether the operation must
    /// replace a file in place (a folder target, or a folder source, is deleted here instead).
    #[allow(clippy::too_many_arguments)]
    fn make_room(
        &self,
        vfs: &Vfs,
        src: &Resolved,
        dst: &Resolved,
        ddir: &Dir,
        dname: &str,
        src_is_dir: bool,
        existing: Existing,
        what: &str,
    ) -> Result<bool> {
        let Ok(dmd) = ddir.symlink_metadata(dname) else {
            return Ok(false);
        };
        if existing == Existing::Refuse {
            return Err(exists_err(what));
        }
        if src.ambient_path().starts_with(dst.ambient_path()) {
            return Err(Up2kError::invalid(format!(
                "{what}: the target is the source or holds it"
            )));
        }
        if dmd.is_dir() || src_is_dir {
            self.delete(vfs, dst, &mut None)?;
            return Ok(false);
        }
        self.forget_jobs_under(dst);
        Ok(true)
    }

    /// Drop unfinished uploads at or below `rel` of `root` (their files are being removed or
    /// moved away; a client handshaking again starts over).
    fn forget_jobs_under(&self, r: &Resolved) {
        let rel = r.rem.as_str();
        let mut gone = Vec::new();
        self.inner.jobs.lock().unwrap().retain(|(root, wark), j| {
            let path = join(&j.dir, &j.name);
            let hit = *root == r.vol.root
                && (rel.is_empty()
                    || path == rel
                    || j.dir == rel
                    || j.dir.starts_with(&format!("{rel}/"))
                    || join(&j.dir, &j.tnam) == rel);
            if hit {
                gone.push((
                    wark.clone(),
                    j.dir.clone(),
                    j.tnam.clone(),
                    j.name.clone(),
                    j.replaces,
                ));
            }
            !hit
        });
        // Drop their files too, or `<name>.PARTIAL` (and an empty placeholder for a new upload)
        // is leaked by `rm`/`mv`/replace. A replacement's target is the pre-existing file.
        if let Ok(root) = Dir::open_ambient_dir(&r.vol.root, cap_std::ambient_authority()) {
            for (_, d, tnam, name, replaces) in &gone {
                let at = |n: &str| {
                    if d.is_empty() {
                        n.to_owned()
                    } else {
                        format!("{d}/{n}")
                    }
                };
                let _ = root.remove_file(at(tnam));
                if !replaces && root.metadata(at(name)).is_ok_and(|m| m.len() == 0) {
                    let _ = root.remove_file(at(name));
                }
            }
        }
        if let Some(db) = self.db(&r.vol) {
            let c = db.lock().unwrap();
            for (w, ..) in gone {
                let _ = fp_db::uploads::drop_pending(&c, w.as_str());
            }
        }
    }

    /// Delete a file or a folder (recursively). `lim` caps the number of files.
    pub fn delete(&self, vfs: &Vfs, target: &Resolved, lim: &mut Option<u64>) -> Result<Removed> {
        let (_, dir, name) = parent_of(target, "rm")?;
        let md = dir.symlink_metadata(&name).map_err(|_| not_found())?;
        let mut out = Removed::default();
        if md.is_dir() && vfs.has_volume_below(target) {
            return Err(Up2kError::invalid(
                "rm: folder contains other volumes; delete those separately",
            ));
        }
        self.forget_jobs_under(target);
        let db = self.db(&target.vol);
        if md.is_dir() {
            let res = rm_tree(&dir, &name, lim, &mut out);
            if let Some(db) = &db {
                // rows of files that survived (a limit) come back with the next scan
                fp_db::uploads::forget_subtree(&mut db.lock().unwrap(), target.rem.as_str())?;
            }
            res?;
        } else {
            if lim.is_some_and(|l| l == 0) {
                return Ok(out);
            }
            dir.remove_file(&name)?;
            *lim = lim.map(|l| l - 1);
            out.files = 1;
            if let Some(db) = &db {
                let rem = target.rem.as_str();
                let (d, n) = rem.rsplit_once('/').unwrap_or(("", rem));
                fp_db::uploads::forget_file(&mut db.lock().unwrap(), d, n)?;
            }
        }
        tracing::info!(
            files = out.files,
            dirs = out.dirs,
            "deleted /{}",
            join(target.vol.vpath.as_str(), target.rem.as_str())
        );
        Ok(out)
    }

    /// An uploader removing their own upload: the index must say this IP and account uploaded
    /// it, within `window`. An unfinished upload of theirs is cancelled instead.
    pub fn unpost(&self, target: &Resolved, who: &Uploader, window: Duration) -> Result<Removed> {
        let rem = target.rem.as_str();
        let (d, n) = rem.rsplit_once('/').unwrap_or(("", rem));
        // an unfinished upload: drop it and its files
        let job = {
            let mut jobs = self.inner.jobs.lock().unwrap();
            let key = jobs
                .iter()
                .find(|((root, _), j)| {
                    *root == target.vol.root
                        && j.dir == d
                        && j.name == n
                        && j.up_ip == who.ip
                        && j.up_by == who.user
                })
                .map(|(k, _)| k.clone());
            key.and_then(|k| jobs.remove(&k).map(|j| (k.1, j)))
        };
        let (_, dir, name) = parent_of(target, "unpost")?;
        if let Some((wark, job)) = job {
            let _ = dir.remove_file(&job.tnam);
            // A replacement leaves the original in place until finish renames over it; a
            // cancelled replacement must not take that original with it.
            if !job.replaces {
                let _ = dir.remove_file(&name);
            }
            if let Some(db) = self.db(&target.vol) {
                let _ = fp_db::uploads::drop_pending(&db.lock().unwrap(), wark.as_str());
            }
            tracing::info!(
                ip = who.ip,
                "unfinished upload cancelled: /{}",
                join(target.vol.vpath.as_str(), rem)
            );
            return Ok(Removed {
                files: 1,
                ..Removed::default()
            });
        }
        let db = self.db(&target.vol).ok_or_else(|| {
            Up2kError::invalid("the unpost feature needs the file index (e2ds) here")
        })?;
        let row = fp_db::uploads::get_file(&db.lock().unwrap(), d, n)?;
        let why = match &row {
            None => Some("file not found"),
            Some(r) if r.up_ip.as_deref() != Some(&who.ip) || r.up_by != who.user => {
                Some("not uploaded by (You)")
            }
            Some(r) if r.up_at.unwrap_or(0) < now() - window.as_secs() as i64 => {
                Some("uploaded too long ago")
            }
            Some(_) => None,
        };
        if let Some(why) = why {
            return Err(Up2kError::invalid(format!("you cannot delete this: {why}")));
        }
        let row = row.expect("the checks above only pass with a row");
        let md = dir.symlink_metadata(&name).map_err(|_| not_found())?;
        if md.is_dir() {
            return Err(Up2kError::invalid("cannot unpost folders"));
        }
        // The row describes the bytes this account uploaded. If the file changed since (another
        // upload finished over it, or an external edit), it is not this uploader's to delete.
        use cap_std::fs::MetadataExt;
        if row.size != md.len() || row.mtime != md.mtime() || row.ino != md.ino() {
            return Err(Up2kError::invalid("the file changed since it was uploaded"));
        }
        dir.remove_file(&name)?;
        fp_db::uploads::forget_file(&mut db.lock().unwrap(), d, n)?;
        tracing::info!(
            ip = who.ip,
            "unposted /{}",
            join(target.vol.vpath.as_str(), rem)
        );
        Ok(Removed {
            files: 1,
            ..Removed::default()
        })
    }

    /// Move or rename `src` to `dst` (the full new path; see [`Existing`] if it exists).
    pub fn mv(&self, vfs: &Vfs, src: &Resolved, dst: &Resolved, existing: Existing) -> Result<()> {
        if src.is_top() {
            return Err(Up2kError::invalid("mv: cannot move a mountpoint"));
        }
        let (sp, sdir, sname) = parent_of(src, "mv")?;
        let (dp, dname) = dst
            .split_last()
            .map(|(p, n)| (p, n.to_owned()))
            .ok_or_else(|| Up2kError::invalid("mv: cannot move onto a mountpoint"))?;
        if dst.ambient_path().starts_with(src.ambient_path()) {
            return Err(Up2kError::invalid("mv: cannot move parent into subfolder"));
        }
        let md = sdir.symlink_metadata(&sname).map_err(|_| not_found())?;
        if md.is_dir() && vfs.has_volume_below(src) {
            return Err(Up2kError::invalid(
                "mv: source folder contains other volumes",
            ));
        }
        dp.create_dir_all()?;
        let ddir = dp.open_dir()?;
        let replace = self.make_room(vfs, src, dst, &ddir, &dname, md.is_dir(), existing, "mv2")?;
        self.forget_jobs_under(src);

        let same_index = src.vol.root == dst.vol.root;
        let carried = if same_index {
            None
        } else {
            self.db(&src.vol).map(|db| {
                let c = db.lock().unwrap();
                if md.is_dir() {
                    fp_db::uploads::get_subtree(&c, src.rem.as_str())
                } else {
                    let rem = src.rem.as_str();
                    let (d, n) = rem.rsplit_once('/').unwrap_or(("", rem));
                    fp_db::uploads::get_file(&c, d, n).map(|r| r.into_iter().collect())
                }
            })
        }
        .transpose()?;

        match rustix::fs::renameat_with(&sdir, &sname, &ddir, &dname, rename_flags(replace)) {
            Ok(()) => {}
            Err(rustix::io::Errno::EXIST) => return Err(exists_err("mv2")),
            Err(rustix::io::Errno::XDEV) => {
                // another filesystem: copy, then remove the source
                if md.is_dir() {
                    ddir.create_dir(&dname)?;
                    if let Err(e) = copy_tree(&sdir.open_dir(&sname)?, &ddir.open_dir(&dname)?) {
                        let _ = ddir.remove_dir_all(&dname);
                        return Err(e.into());
                    }
                    sdir.remove_dir_all(&sname)?;
                } else {
                    copy_file(&mut sdir.open(&sname)?.into_std(), &ddir, &dname, replace)?;
                    sdir.remove_file(&sname)?;
                }
            }
            Err(e) => return Err(io::Error::from(e).into()),
        }

        // the index follows
        let (sd, dd) = (src.rem.as_str(), dst.rem.as_str());
        if same_index {
            if let Some(db) = self.db(&src.vol) {
                let mut c = db.lock().unwrap();
                if md.is_dir() {
                    fp_db::uploads::move_subtree(&mut c, sd, dd)?;
                } else {
                    fp_db::uploads::move_file(
                        &mut c,
                        (sp.rem.as_str(), &sname),
                        (dp.rem.as_str(), &dname),
                    )?;
                }
            }
        } else {
            if let Some(db) = self.db(&src.vol) {
                let mut c = db.lock().unwrap();
                if md.is_dir() {
                    fp_db::uploads::forget_subtree(&mut c, sd)?;
                } else {
                    fp_db::uploads::forget_file(&mut c, sp.rem.as_str(), &sname)?;
                }
            }
            if let (Some(db), Some(rows)) = (self.db(&dst.vol), carried) {
                let moved: Vec<_> = rows
                    .into_iter()
                    .map(|mut r| {
                        if md.is_dir() {
                            r.dir = format!("{dd}{}", &r.dir[sd.len()..]);
                        } else {
                            r.dir = dp.rem.as_str().to_owned();
                            r.name = dname.clone();
                        }
                        r
                    })
                    .collect();
                fp_db::uploads::put_rows(&mut db.lock().unwrap(), &moved)?;
            }
        }
        tracing::info!(
            "moved /{} to /{}",
            join(src.vol.vpath.as_str(), sd),
            join(dst.vol.vpath.as_str(), dd)
        );
        Ok(())
    }

    /// Copy `src` (a file, or a folder walked with `id`'s read permission at every level) to
    /// `dst` (the full new path; see [`Existing`] if it exists). Returns the number of files
    /// copied.
    pub fn cp(
        &self,
        vfs: &Vfs,
        id: &Identity,
        src_vp: &VPath,
        src: &Resolved,
        dst: &Resolved,
        existing: Existing,
    ) -> Result<u64> {
        let (_, sdir, sname) = parent_of(src, "cp")?;
        let (dp, n) = dst
            .split_last()
            .ok_or_else(|| Up2kError::invalid("cp: cannot copy onto a mountpoint"))?;
        let dname = n.to_owned();
        if dst.ambient_path().starts_with(src.ambient_path()) {
            return Err(Up2kError::invalid("cp: cannot copy parent into subfolder"));
        }
        dp.create_dir_all()?;
        let ddir = dp.open_dir()?;
        let md = sdir.metadata(&sname).map_err(|_| not_found())?;
        let replace = self.make_room(vfs, src, dst, &ddir, &dname, md.is_dir(), existing, "cp")?;
        let sdb = self.db(&src.vol);
        let ddb = self.db(&dst.vol);
        let lookup = |vol_root: &std::path::Path, rel: &str| -> Option<fp_db::uploads::Carried> {
            let db = sdb.as_ref().filter(|_| *vol_root == *src.vol.root)?;
            let (d, n) = rel.rsplit_once('/').unwrap_or(("", rel));
            fp_db::uploads::get_file(&db.lock().unwrap(), d, n)
                .ok()
                .flatten()
        };
        // one flush per `FLUSH` files instead of buffering a whole tree's rows
        const FLUSH: usize = 512;
        let mut rows: Vec<fp_db::uploads::Carried> = Vec::new();
        let mut copied = 0u64;
        let mut copy_one =
            |from: &Resolved, ddir: &Dir, drel: &str, dname: &str, replace: bool| -> Result<()> {
                let mut f = from.open(OpenMode::Read)?;
                // the source's on-disk identity *before* copying, to judge the indexed hash
                let src_meta = f.metadata().ok();
                let n = copy_file(&mut f, ddir, dname, replace)?;
                copied += 1;
                let indexed = lookup(&from.vol.root, from.rem.as_str());
                let mut row = indexed.clone().unwrap_or(fp_db::uploads::Carried {
                    dir: String::new(),
                    name: String::new(),
                    size: n,
                    mtime: 0,
                    ino: 0,
                    hash: None,
                    up_at: None,
                    up_ip: None,
                    up_by: None,
                    up_life: None,
                });
                let m = ddir.metadata(dname)?;
                // The indexed hash is only trustworthy if the source on disk still matches the row
                // it was computed for. A same-size edit changes mtime (and usually ino), so compare
                // all three — not just the size — before carrying the hash across.
                let hash_is_stale = match (&indexed, &src_meta) {
                    (Some(idx), Some(sm)) => {
                        use std::os::unix::fs::MetadataExt as _;
                        sm.len() != idx.size || sm.mtime() != idx.mtime || sm.ino() != idx.ino
                    }
                    // no index row, or couldn't stat the source: no hash to trust anyway
                    _ => true,
                };
                if row.size != n || hash_is_stale {
                    row.hash = None; // the source changed since it was indexed
                }
                row.dir = drel.to_owned();
                row.name = dname.to_owned();
                row.size = n;
                row.mtime = cap_std::fs::MetadataExt::mtime(&m);
                row.ino = cap_std::fs::MetadataExt::ino(&m);
                rows.push(row);
                if rows.len() >= FLUSH {
                    if let Some(db) = &ddb {
                        fp_db::uploads::put_rows(&mut db.lock().unwrap(), &rows)?;
                    }
                    rows.clear();
                }
                Ok(())
            };
        if md.is_dir() {
            ddir.create_dir(&dname)?;
            let top = ddir.open_dir(&dname)?;
            for item in Walker::new(vfs, id, src_vp.clone(), true) {
                let drel = join(dst.rem.as_str(), &item.rel);
                let (rd, rn) = item.rel.rsplit_once('/').unwrap_or(("", &item.rel));
                if item.is_dir {
                    top.create_dir_all(&item.rel)?;
                } else {
                    let parent = if rd.is_empty() {
                        top.try_clone()?
                    } else {
                        top.open_dir(rd)?
                    };
                    let drd = drel.rsplit_once('/').map_or("", |(p, _)| p);
                    copy_one(&item.resolved, &parent, drd, rn, false)?;
                }
            }
        } else {
            copy_one(src, &ddir, dp.rem.as_str(), &dname, replace)?;
        }
        if let Some(db) = ddb {
            fp_db::uploads::put_rows(&mut db.lock().unwrap(), &rows)?;
        }
        tracing::info!(
            files = copied,
            "copied /{} to /{}",
            src_vp,
            join(dst.vol.vpath.as_str(), dst.rem.as_str())
        );
        Ok(copied)
    }
}

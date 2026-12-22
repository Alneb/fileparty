//! Giving a file the server fetched itself (fp-fetch) its place, under the same rules as an
//! upload: the volume's limits and free space, a name that replaces nothing, the volume's mode
//! and owner for new files, and a row in the index.

use std::io;

use cap_std::fs::{Dir, MetadataExt as _, OpenOptions};
use fp_vfs::Resolved;

use crate::{Replace, Result, Up2k, Up2kError, Uploader, finish, names, now};

impl Up2k {
    /// Moves `staged` from `from` (a folder on the same filesystem) into `folder` as `name`, or
    /// a variant of it when that is taken. Returns the name it got.
    pub fn adopt(
        &self,
        folder: &Resolved,
        from: &Dir,
        staged: &str,
        name: &str,
        who: &Uploader,
    ) -> Result<String> {
        let name = names::check_name(name)?;
        let md = from.symlink_metadata(staged)?;
        if !md.is_file() {
            return Err(Up2kError::invalid("the download is not a file"));
        }
        self.note_life(who);
        // held until the index row is written
        let mut admitted = self.admit(folder, who, Some(md.len()))?;
        // the bytes are on this disk already
        names::check_space(folder, 0)?;
        let dir = folder.open_dir()?;
        let t = now();
        let file = from.open_with(staged, OpenOptions::new().read(true).write(true))?;
        let nf = folder.vol.flags.new_files;
        fp_vfs::set_new_owner(&file, nf.file_mode, nf)?;
        admitted.complete(md.len())?;
        let claim = names::claim(&dir, folder, &name, Replace::No, t, t, who)?;
        let placed = (|| -> io::Result<(u64, i64)> {
            let f = file.into_std();
            finish::set_mtime(&f, t)?;
            f.sync_data()?;
            from.rename(staged, &dir, &claim.name)?;
            Ok((dir.metadata(&claim.name)?.ino(), t))
        })();
        let (ino, mtime) = match placed {
            Ok(x) => x,
            Err(e) => {
                let _ = dir.remove_file(&claim.name); // our empty placeholder
                return Err(e.into());
            }
        };
        if let Some(db) = self.db(&folder.vol) {
            let rel = folder.rem.as_str();
            finish::record(&db, rel, &claim.name, md.len(), mtime, ino, None, who)?;
        }
        Ok(claim.name)
    }
}

//! Putting a file in place: finishing an upload, and dedup (the content is on the volume
//! already, so the server copies it instead of receiving it).

use std::io;
use std::time::{Duration, UNIX_EPOCH};

use cap_std::fs::{MetadataExt as _, OpenOptions};
use fp_vfs::Resolved;

use crate::{Db, Job, Replace, Reply, Result, Uploader, Wark, join, names, now};

pub fn set_mtime(f: &std::fs::File, lmod: i64) -> io::Result<()> {
    let t = UNIX_EPOCH + Duration::from_secs(lmod.max(0) as u64);
    f.set_times(std::fs::FileTimes::new().set_modified(t))
}

/// Index a file that just got into place.
#[allow(clippy::too_many_arguments)]
pub fn record(
    db: &Db,
    dir: &str,
    name: &str,
    size: u64,
    mtime: i64,
    ino: u64,
    wark: Option<&Wark>,
    who: &Uploader,
) -> Result<()> {
    fp_db::uploads::record_file(
        &mut db.lock().unwrap(),
        &fp_db::uploads::FileRow {
            dir,
            name,
            size,
            mtime,
            ino,
            hash: wark.map(Wark::as_str),
            up_at: now(),
            up_ip: &who.ip,
            up_by: who.user.as_deref(),
            up_life: who.life.map(|s| s as i64),
        },
    )?;
    Ok(())
}

/// The last chunk is in: move the `.PARTIAL` over the reserved name and index the file.
/// Returns the file's inode (what [`crate::finished`] checks the disk against).
pub fn finish(folder: &Resolved, db: Option<&Db>, wark: &Wark, job: &Job) -> Result<u64> {
    let dir = folder.open_dir()?;
    {
        let f = dir
            .open_with(&job.tnam, OpenOptions::new().write(true))?
            .into_std();
        set_mtime(&f, job.lmod)?;
    }
    dir.rename(&job.tnam, &dir, &job.name)?;
    let ino = dir.metadata(&job.name)?.ino();
    if let Some(db) = db {
        let who = Uploader {
            ip: job.up_ip.clone(),
            user: job.up_by.clone(),
            may_delete: false,
            life: job.life,
        };
        fp_db::uploads::record_file(
            &mut db.lock().unwrap(),
            &fp_db::uploads::FileRow {
                dir: &job.dir,
                name: &job.name,
                size: job.size,
                mtime: job.lmod,
                ino,
                hash: Some(wark.as_str()),
                up_at: now(),
                up_ip: &who.ip,
                up_by: who.user.as_deref(),
                up_life: who.life.map(|s| s as i64),
            },
        )?;
        fp_db::uploads::drop_pending(&db.lock().unwrap(), wark.as_str())?;
    }
    tracing::info!(
        ip = job.up_ip,
        user = job.up_by.as_deref().unwrap_or("*"),
        secs = now() - job.t0,
        "upload finished: {} ({} bytes)",
        join(&join(folder.vol.vpath.as_str(), &job.dir), &job.name),
        job.size
    );
    Ok(ino)
}

/// If the index knows a file with this content (and the disk agrees), put a copy at the target
/// and return the finished reply; `None` when there is nothing to copy from.
#[allow(clippy::too_many_arguments)]
pub fn dedup(
    folder: &Resolved,
    db: &Db,
    wark: &Wark,
    name: &str,
    purl: &str,
    size: u64,
    lmod: i64,
    replace: Replace,
    who: &Uploader,
    admit: &dyn Fn() -> Result<crate::limits::Admission>,
) -> Result<Option<Reply>> {
    let dir = folder.rem.as_str();
    let mut hits = fp_db::uploads::find_by_hash(&db.lock().unwrap(), wark.as_str())?;
    // the target itself first, then the same folder (likely the same disk area), then the rest
    hits.sort_by_key(|h| (!(h.dir == dir && h.name == name), h.dir != dir));
    let reply = |name: &str, lmod: i64| Reply {
        name: name.to_owned(),
        purl: purl.to_owned(),
        size,
        lmod,
        sprs: true,
        hash: Vec::new(),
        dwrk: wark.as_str().to_owned(),
        wark: wark.as_str().to_owned(),
    };
    for hit in hits {
        let rel = join(&hit.dir, &hit.name);
        let src = folder.vol.locate(&rel).ok();
        let md = src.as_ref().and_then(|r| r.metadata().ok());
        let valid = md.as_ref().is_some_and(|m| {
            m.is_file()
                && m.len() == size
                && hit.size == size
                && std::os::unix::fs::MetadataExt::mtime(m) == hit.mtime
                && std::os::unix::fs::MetadataExt::ino(m) == hit.ino
        });
        let (Some(src), true) = (src, valid) else {
            tracing::info!("dedup candidate changed on disk, forgetting its hash: {rel}");
            fp_db::uploads::clear_hash(&db.lock().unwrap(), &hit.dir, &hit.name)?;
            continue;
        };
        if hit.dir == dir && hit.name == name {
            // the same file at the same place: nothing to do
            return Ok(Some(reply(name, hit.mtime)));
        }

        // A dedup is a full copy unless the filesystem reflinks (upstream symlinks, which cost
        // nothing), so it obeys the volume's `df` like an upload does: otherwise one upload plus
        // many tiny handshakes could fill the disk without sending the data again.
        // The copy is a new file: the volume's upload limits apply (upstream runs `lim.all`
        // here too). Held until the copy's index row is written.
        let _admitted = admit()?;
        names::check_space(folder, size)?;
        let dirh = folder.open_dir()?;
        let t0 = now();
        let claim = names::claim(&dirh, folder, name, replace, lmod, t0, who)?;
        let final_name = claim.name;
        let tmp = names::create_partial(&dirh, folder, &final_name, 0)?;
        let copied = (|| -> io::Result<u64> {
            let mut from = src.open(fp_vfs::OpenMode::Read)?;
            let mut to = dirh
                .open_with(&tmp, OpenOptions::new().write(true))?
                .into_std();
            // std uses copy_file_range here: in-kernel, and a reflink on btrfs/xfs
            let n = io::copy(&mut from, &mut to)?;
            if n != size {
                return Err(io::Error::other(format!("{rel} changed while copying")));
            }
            set_mtime(&to, lmod)?;
            dirh.rename(&tmp, &dirh, &final_name)?;
            Ok(dirh.metadata(&final_name)?.ino())
        })();
        let ino = match copied {
            Ok(ino) => ino,
            Err(e) => {
                let _ = dirh.remove_file(&tmp);
                if !claim.replaces {
                    let _ = dirh.remove_file(&final_name);
                }
                return Err(e.into());
            }
        };
        record(db, dir, &final_name, size, lmod, ino, Some(wark), who)?;
        tracing::info!(
            ip = who.ip,
            "upload deduplicated: {}{} copied from /{}",
            purl,
            final_name,
            join(folder.vol.vpath.as_str(), &rel)
        );
        return Ok(Some(reply(&final_name, lmod)));
    }
    Ok(None)
}

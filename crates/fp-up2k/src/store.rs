//! Whole-file writes that are not up2k: PUT, multipart `bput`, the text editor's save.
//!
//! Same rules as an up2k upload: the name is checked and reserved, the data goes to a
//! `.PARTIAL` that is renamed into place only when complete (a reader never sees half a file,
//! and a failed upload leaves nothing behind), and the index gets a row. When the size is known
//! up front, the up2k chunk hashes are computed while writing, so the row carries the wark and
//! later uploads of the same content dedup against it.

use std::io::{self, Write};

use crate::hash::Sha512;
use cap_std::fs::OpenOptions;
use fp_vfs::Resolved;

use crate::{
    ChunkHash, Replace, Result, Up2k, Up2kError, Uploader, Wark, chunk_size, finish, names,
};

/// A stored file.
#[derive(Debug, Clone)]
pub struct Stored {
    /// The name it got (differs from the request after a collision).
    pub name: String,
    pub size: u64,
    /// SHA-512 of the whole file.
    pub sha512: [u8; 64],
}

impl Stored {
    /// upstream's `sha_b64`: the first 33 bytes, urlsafe base64.
    pub fn sha_b64(&self) -> String {
        ChunkHash::from_digest(&self.sha512).as_str().to_owned()
    }

    /// upstream's truncated hex (SHA-512/224 length, against length extension).
    pub fn sha_hex56(&self) -> String {
        self.sha512
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()[..56]
            .to_owned()
    }
}

/// What to write and how.
#[derive(Debug, Clone)]
pub struct StoreReq<'a> {
    pub name: &'a str,
    pub replace: Replace,
    /// The announced size (Content-Length of a PUT); `None` for multipart parts.
    pub size: Option<u64>,
    /// Last-modified time to set (unix seconds); `None` = now.
    pub lmod: Option<i64>,
}

/// What a completed write produced.
struct Written {
    size: u64,
    sha512: [u8; 64],
    /// The up2k chunk hashes, when the size was known up front.
    chunks: Option<Vec<ChunkHash>>,
    ino: u64,
}

/// Running up2k chunk hashes, for a file whose size is known.
struct Chunker {
    csz: u64,
    at: u64,
    cur: Sha512,
    done: Vec<ChunkHash>,
}

impl Chunker {
    fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let n = ((self.csz - self.at) as usize).min(data.len());
            self.cur.update(&data[..n]);
            self.at += n as u64;
            data = &data[n..];
            if self.at == self.csz {
                self.cut();
            }
        }
    }

    fn cut(&mut self) {
        let h = std::mem::take(&mut self.cur).finalize();
        self.done.push(ChunkHash::from_digest(&h));
        self.at = 0;
    }

    fn finish(mut self) -> Vec<ChunkHash> {
        if self.at > 0 {
            self.cut();
        }
        self.done
    }
}

impl Up2k {
    /// Write a whole file into `folder` (resolved with write permission).
    pub fn store<B: AsRef<[u8]>>(
        &self,
        folder: &Resolved,
        req: &StoreReq,
        who: &Uploader,
        body: impl Iterator<Item = io::Result<B>>,
    ) -> Result<Stored> {
        let name = names::check_name(req.name)?;
        self.note_life(who);
        folder.create_dir_all().map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists | io::ErrorKind::NotADirectory => {
                Up2kError::invalid("some file got your folder name")
            }
            _ => Up2kError::Io(e),
        })?;
        // the volume's upload limits; held until the index row is written (end of this fn)
        let mut admitted = self.admit(folder, who, req.size)?;
        names::check_space(folder, req.size.unwrap_or(0))?;
        let db = self.db(&folder.vol);
        let dirh = folder.open_dir()?;
        let now = crate::now();
        let lmod = req.lmod.unwrap_or(now);
        let claim = names::claim(&dirh, folder, &name, req.replace, lmod, now, who)?;
        let final_name = claim.name.clone();
        let tmp = match names::create_partial(&dirh, folder, &final_name, 0) {
            Ok(t) => t,
            Err(e) => {
                if !claim.replaces {
                    let _ = dirh.remove_file(&final_name);
                }
                return Err(e);
            }
        };
        let written = (|| -> Result<Written> {
            let mut f = dirh
                .open_with(&tmp, OpenOptions::new().write(true))?
                .into_std();
            let mut whole = Sha512::new();
            let mut chunker = req.size.map(|sz| Chunker {
                csz: chunk_size(sz),
                at: 0,
                cur: Sha512::new(),
                done: Vec::new(),
            });
            let mut n = 0u64;
            // an unknown-size stream (chunked bput/PUT) isn't bounded by `df` up front, so for a
            // volume with `min_free` set, re-check the disk every `SPACE_CHECK_EVERY` bytes and
            // abort before it fills past the reserve. Known-size uploads were already checked.
            const SPACE_CHECK_EVERY: u64 = 64 << 20;
            let stream_min_free = req
                .size
                .is_none()
                .then(|| folder.vol.flags.min_free)
                .flatten();
            let mut next_space_check = SPACE_CHECK_EVERY;
            let mut out = io::BufWriter::with_capacity(256 << 10, &mut f);
            for piece in body {
                let piece = piece?;
                let p = piece.as_ref();
                n += p.len() as u64;
                if req.size.is_some_and(|sz| n > sz) {
                    return Err(Up2kError::invalid("incorrect content-length from client"));
                }
                // a body of unknown size stops at the first byte past a limit
                admitted.check_len(n)?;
                if let Some(min) = stream_min_free
                    && n >= next_space_check
                {
                    next_space_check = n + SPACE_CHECK_EVERY;
                    out.flush()?;
                    let stv = rustix::fs::fstatvfs(&dirh).map_err(io::Error::from)?;
                    let free = stv.f_bavail.saturating_mul(stv.f_frsize);
                    if free < min {
                        return Err(Up2kError::Full(format!(
                            "server HDD is full; {} GiB free",
                            free >> 30
                        )));
                    }
                }
                out.write_all(p)?;
                whole.update(p);
                if let Some(c) = &mut chunker {
                    c.update(p);
                }
            }
            out.flush()?;
            drop(out);
            if req.size.is_some_and(|sz| n != sz) {
                return Err(Up2kError::invalid(
                    "client disconnected or sent less than its content-length",
                ));
            }
            admitted.complete(n)?;
            finish::set_mtime(&f, lmod)?;
            dirh.rename(&tmp, &dirh, &final_name)?;
            let ino = std::os::unix::fs::MetadataExt::ino(&f.metadata()?);
            Ok(Written {
                size: n,
                sha512: whole.finalize(),
                chunks: chunker.map(Chunker::finish),
                ino,
            })
        })();
        let Written {
            size,
            sha512,
            chunks,
            ino,
        } = match written {
            Ok(w) => w,
            Err(e) => {
                let _ = dirh.remove_file(&tmp);
                // our placeholder; a replaced file is still the old one, untouched
                if !claim.replaces && dirh.metadata(&final_name).is_ok_and(|m| m.len() == 0) {
                    let _ = dirh.remove_file(&final_name);
                }
                return Err(e);
            }
        };
        if let Some(db) = &db {
            let wark = chunks.map(|c| {
                if c.is_empty() {
                    Wark::from_metadata(size, lmod, folder.rem.as_str(), &final_name)
                } else {
                    Wark::from_hashes(size, &c)
                }
            });
            finish::record(
                db,
                folder.rem.as_str(),
                &final_name,
                size,
                lmod,
                ino,
                wark.as_ref(),
                who,
            )?;
        }
        tracing::info!(
            ip = who.ip,
            user = who.user.as_deref().unwrap_or("*"),
            "stored /{} ({size} bytes)",
            crate::join(
                &crate::join(folder.vol.vpath.as_str(), folder.rem.as_str()),
                &final_name
            )
        );
        Ok(Stored {
            name: final_name,
            size,
            sha512,
        })
    }
}

//! fp-up2k: copyparty's resumable, deduplicating upload protocol, wire-compatible with upstream
//! (its `up2k.js`, `u2c.py`, and our Svelte client).
//!
//! The protocol: the client hashes its file in chunks ([`proto::chunk_size`]), sends a JSON
//! handshake with the chunk list, POSTs the chunks the server says it needs (several adjacent
//! ones "stitched" into one request), and handshakes again until nothing is missing.
//!
//! Compared with upstream's `Up2k`:
//! - No global mutex. The registry lock is held only for map lookups and bookkeeping, never
//!   across disk I/O, hashing or SQLite; the scanner never takes it at all (uploads pause the
//!   scanner instead, via `Indexer::busy`, taken by the caller). Upstream holds one mutex
//!   across handshakes, hashing and its scanner, so a big scan stalls every upload (503).
//! - Dedup copies the file (`copy_file_range`: a reflink where the filesystem can) instead of
//!   creating symlinks, and trusts an index entry only when size, mtime and inode still match
//!   the disk, instead of re-hashing the whole source file.
//! - Unfinished uploads persist in the volume's index (`uploads` table) instead of a pickled
//!   snapshot file.
//! - The chunk list must fit the file size (upstream trusts it), and every chunk POST is checked
//!   for the exact byte count before anything is written.
//!
//! Everything here is blocking; the HTTP layer runs it on the blocking pool.

mod adopt;
mod finish;
mod finished;
pub mod fsops;
pub mod hash;
mod limits;
mod names;
#[cfg(kani)]
mod proofs;
pub mod proto;
mod store;

use std::collections::{HashMap, HashSet};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::hash::Sha512;
use fp_vfs::{Resolved, Volume};
use rusqlite::Connection;
use serde::Serialize;

pub use fsops::{Existing, Removed};
pub use proto::{ChunkHash, HashHeader, Wark, chunk_count, chunk_size, parse_hash_header};
pub use store::{StoreReq, Stored};

/// How often an upload's progress is written to the index (it resumes from there after a
/// restart; chunks confirmed since are simply sent again).
const PERSIST_EVERY: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum Up2kError {
    /// 400. The texts the clients look for are upstream's, verbatim.
    #[error("{0}")]
    Invalid(String),
    /// 409: the upload is refused for good (the client stops).
    #[error("{0}")]
    Conflict(String),
    /// 422: not now (the client waits and handshakes again).
    #[error("{0}")]
    Later(String),
    /// 429: a per-client upload limit (`maxn`, `maxb`) is reached for now.
    #[error("{0}")]
    TooMany(String),
    /// 507: the volume is (almost) full.
    #[error("{0}")]
    Full(String),
    #[error("filesystem error: {0}")]
    Io(#[from] io::Error),
    #[error("index error: {0}")]
    Db(#[from] rusqlite::Error),
}

impl Up2kError {
    fn invalid(s: impl Into<String>) -> Up2kError {
        Up2kError::Invalid(s.into())
    }
}

pub type Result<T> = std::result::Result<T, Up2kError>;

/// What to do when the target name exists (handshake `replace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Replace {
    /// Upload under a new name.
    #[default]
    No,
    Always,
    /// Only if the upload is newer than the existing file (`"mt"`).
    IfNewer,
    /// Refuse the upload (`"skip"`).
    Skip,
}

impl Replace {
    /// upstream accepts `true` or a string containing `skip` / `mt`.
    pub fn from_json(v: Option<&serde_json::Value>) -> Replace {
        match v {
            Some(serde_json::Value::Bool(true)) => Replace::Always,
            Some(serde_json::Value::String(s)) => {
                let s = s.to_ascii_lowercase();
                if s.contains("skip") {
                    Replace::Skip
                } else if s.contains("mt") {
                    Replace::IfNewer
                } else if s.is_empty() || s == "0" || s == "false" {
                    Replace::No
                } else {
                    Replace::Always
                }
            }
            Some(serde_json::Value::Number(n)) if n.as_i64() != Some(0) => Replace::Always,
            _ => Replace::No,
        }
    }
}

/// A handshake as the client sent it.
#[derive(Debug, Clone)]
pub struct Handshake {
    pub name: String,
    pub size: u64,
    /// Client's last-modified time (unix seconds).
    pub lmod: Option<i64>,
    pub hashes: Vec<String>,
    pub replace: Replace,
}

/// Who is uploading.
#[derive(Debug, Clone)]
pub struct Uploader {
    pub ip: String,
    pub user: Option<String>,
    /// May delete in the target folder (needed to replace a file).
    pub may_delete: bool,
    /// How long the uploader wants the file kept, in seconds (upstream `life`). Only counts on
    /// a volume with a `lifetime`, and only when shorter than it; `None` = the volume's.
    pub life: Option<u64>,
}

/// The handshake reply (upstream's JSON field names).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Reply {
    /// The name the file gets (differs from the request when that name was taken).
    pub name: String,
    /// The folder to POST chunks to (raw, not percent-encoded, like upstream).
    pub purl: String,
    pub size: u64,
    pub lmod: i64,
    /// The server accepts chunks out of order (always: Linux filesystems are sparse).
    pub sprs: bool,
    /// The chunks still needed.
    pub hash: Vec<String>,
    pub dwrk: String,
    pub wark: String,
}

/// An unfinished upload.
#[derive(Debug)]
struct Job {
    /// Folder relative to the volume root.
    dir: String,
    /// Final name, and the name the client asked for (they differ after a rename).
    name: String,
    req_name: String,
    /// The `.PARTIAL` file being written, in `dir`.
    tnam: String,
    /// `name` is an existing file to be replaced on finish, not our placeholder.
    replaces: bool,
    size: u64,
    lmod: i64,
    csz: u64,
    hashes: Vec<ChunkHash>,
    /// Missing chunks: unique, in file order.
    need: Vec<ChunkHash>,
    /// Chunks some request is writing right now.
    busy: HashSet<ChunkHash>,
    /// Sub-chunk uploads in progress: next expected offset and the running hash.
    subc: HashMap<ChunkHash, (u64, Sha512)>,
    up_ip: String,
    up_by: Option<String>,
    /// The lifetime the uploader asked for (see [`Uploader::life`]), for the finished file.
    life: Option<u64>,
    t0: i64,
    /// Last activity (unix seconds): abandoned uploads expire after `snap-drop` without one.
    poke: i64,
    persisted: Instant,
    /// The open partial file, reused by every chunk POST (upstream's `FHC`): opening the folder
    /// and the file per POST cost more than writing a chunk on fast storage. Closed with the job.
    fh: Option<OpenPartial>,
}

#[derive(Debug)]
/// A cached partial-file handle; [`MAX_OPEN`] of them at most, counted in [`Inner::open`].
struct OpenPartial {
    file: Arc<std::fs::File>,
    count: Arc<std::sync::atomic::AtomicUsize>,
}

impl Drop for OpenPartial {
    fn drop(&mut self) {
        self.count
            .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Partial files kept open across POSTs; uploads beyond this open theirs per POST (stalled
/// uploads must not use up the file descriptors).
const MAX_OPEN: usize = 64;

impl Job {
    fn reply(&self, purl: &str, wark: &Wark) -> Reply {
        Reply {
            name: self.name.clone(),
            purl: purl.to_owned(),
            size: self.size,
            lmod: self.lmod,
            sprs: true,
            hash: self.need.iter().map(|h| h.as_str().to_owned()).collect(),
            dwrk: wark.as_str().to_owned(),
            wark: wark.as_str().to_owned(),
        }
    }

    /// The same upload target (the client keeps sending its own name after a rename).
    fn targets(&self, dir: &str, name: &str) -> bool {
        self.dir == dir && (self.name == name || self.req_name == name)
    }

    fn pending_row(&self, wark: &Wark) -> fp_db::uploads::PendingRow {
        fp_db::uploads::PendingRow {
            wark: wark.as_str().to_owned(),
            dir: self.dir.clone(),
            name: self.name.clone(),
            tnam: self.tnam.clone(),
            size: self.size,
            lmod: self.lmod,
            hashes: self.hashes.iter().map(|h| h.as_str().to_owned()).collect(),
            need: self.need.iter().map(|h| h.as_str().to_owned()).collect(),
            up_ip: self.up_ip.clone(),
            up_by: self.up_by.clone(),
            t0: self.t0,
            poke: self.poke,
            replaces: self.replaces,
            life: self.life.map(|s| s as i64),
        }
    }
}

/// Volumes are told apart by root folder: two volumes over one folder share uploads and index.
type JobKey = (PathBuf, Wark);
type Db = Arc<Mutex<Connection>>;

#[derive(Default)]
struct Inner {
    jobs: Mutex<HashMap<JobKey, Job>>,
    /// Roots whose persisted uploads have been loaded.
    loaded: Mutex<HashSet<PathBuf>>,
    dbs: Mutex<HashMap<PathBuf, Db>>,
    /// The volumes' opt-in upload limits (outlives config reloads, like the registry).
    limits: limits::Limiter,
    /// Cached partial-file handles ([`MAX_OPEN`]).
    open: Arc<std::sync::atomic::AtomicUsize>,
    /// Finished uploads on volumes without an index, for the client's confirming handshake.
    finished: Mutex<finished::Finished>,
    /// The soonest an upload that asked for its own lifetime may expire (unix seconds, 0 =
    /// none noted): the lifetime sweeper polls this instead of the index, so a 2-minute
    /// lifetime is honoured without querying every few seconds ([`Up2k::life_due`]).
    life_due: std::sync::atomic::AtomicI64,
}

/// The upload registry. Cheap to clone; one per server (it outlives config reloads).
#[derive(Clone, Default)]
pub struct Up2k {
    inner: Arc<Inner>,
}

/// The indexer's content hash ([`fp_db::ContentHash`]): the up2k wark of the file.
pub fn content_hash(r: &mut dyn std::io::Read, size: u64) -> std::io::Result<String> {
    Wark::of_reader(r, size).map(|w| w.as_str().to_owned())
}

/// Unix time in seconds.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// `dir/name`, either side may be empty (no doubled or dangling slash).
fn join(dir: &str, name: &str) -> String {
    match (dir.is_empty(), name.is_empty()) {
        (true, _) => name.to_owned(),
        (_, true) => dir.to_owned(),
        _ => format!("{dir}/{name}"),
    }
}

/// upstream's `purl`: `/<folder vpath>/`, or `/` (in share space through a share).
fn purl_of(folder: &Resolved) -> String {
    let v = folder.vpath();
    let v = v.trim_matches('/');
    if v.is_empty() {
        "/".into()
    } else {
        format!("/{v}/")
    }
}

impl Up2k {
    pub fn new() -> Up2k {
        Up2k::default()
    }

    /// An upload asked to be kept `who.life` seconds: wake the sweeper by then. Noted when the
    /// upload starts, so it is early (the sweep then finds nothing and asks the index).
    pub(crate) fn note_life(&self, who: &Uploader) {
        if let Some(s) = who.life {
            let due = now().saturating_add(s.min(i64::MAX as u64 / 2) as i64);
            let cur = &self.inner.life_due;
            let _ = cur.try_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |c| (c == 0 || due < c).then_some(due),
            );
        }
    }

    /// The soonest noted lifetime (see `note_life`), if any.
    pub fn life_due(&self) -> Option<i64> {
        let v = self
            .inner
            .life_due
            .load(std::sync::atomic::Ordering::Relaxed);
        (v != 0).then_some(v)
    }

    /// The sweeper ran at `at`: forget noted lifetimes due by then.
    pub fn life_swept(&self, at: i64) {
        let _ = self.inner.life_due.try_update(
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
            |c| (c != 0 && c <= at).then_some(0),
        );
    }

    /// The volume's index for writing (`None` without `e2ds`: then uploads still work, without
    /// dedup or resume-after-restart, like upstream without `-e2d`).
    fn db(&self, vol: &Volume) -> Option<Db> {
        if !vol.flags.index {
            return None;
        }
        let mut dbs = self.inner.dbs.lock().unwrap();
        if let Some(d) = dbs.get(&vol.root) {
            return Some(d.clone());
        }
        let path = fp_db::vol_db_path(vol);
        let opened = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .map_err(|e| e.to_string())
            .and_then(|_| fp_db::open_rw(&path).map_err(|e| e.to_string()));
        match opened {
            Ok(c) => {
                let d = Arc::new(Mutex::new(c));
                dbs.insert(vol.root.clone(), d.clone());
                Some(d)
            }
            Err(e) => {
                tracing::warn!(vol = %vol.vpath, "uploads go unindexed: {e}");
                None
            }
        }
    }

    /// Load the volume's unfinished uploads once (after a restart). Ones whose `.PARTIAL` is
    /// gone are forgotten.
    fn ensure_loaded(&self, vol: &Arc<Volume>) {
        if !self.inner.loaded.lock().unwrap().insert(vol.root.clone()) {
            return;
        }
        let Some(db) = self.db(vol) else { return };
        let rows = match fp_db::uploads::load_pending(&db.lock().unwrap()) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(vol = %vol.vpath, "cannot load unfinished uploads: {e}");
                return;
            }
        };
        let mut kept = 0;
        for row in rows {
            let ok = vol
                .locate(&join(&row.dir, &row.tnam))
                .ok()
                .and_then(|r| r.metadata().ok())
                .is_some_and(|m| m.is_file() && m.len() == row.size);
            let hashes: Option<Vec<ChunkHash>> =
                row.hashes.iter().map(|h| ChunkHash::parse(h)).collect();
            let need: Option<Vec<ChunkHash>> =
                row.need.iter().map(|h| ChunkHash::parse(h)).collect();
            let wark = Wark::parse(&row.wark);
            let (true, Some(hashes), Some(need), Some(wark)) = (ok, hashes, need, wark) else {
                tracing::info!(vol = %vol.vpath, dir = row.dir, name = row.name, "forgetting unfinished upload (partial file gone)");
                let _ = fp_db::uploads::drop_pending(&db.lock().unwrap(), &row.wark);
                continue;
            };
            let job = Job {
                csz: chunk_size(row.size),
                dir: row.dir,
                req_name: row.name.clone(),
                name: row.name,
                tnam: row.tnam,
                replaces: row.replaces,
                size: row.size,
                lmod: row.lmod,
                hashes,
                need,
                busy: HashSet::new(),
                subc: HashMap::new(),
                up_ip: row.up_ip,
                up_by: row.up_by,
                life: row.life.and_then(|s| u64::try_from(s).ok()),
                t0: row.t0,
                poke: row.poke,
                persisted: Instant::now(),
                fh: None,
            };
            self.inner
                .jobs
                .lock()
                .unwrap()
                .insert((vol.root.clone(), wark), job);
            kept += 1;
        }
        if kept > 0 {
            tracing::info!(vol = %vol.vpath, uploads = kept, "resuming unfinished uploads");
        }
    }

    /// Admit one new file into `folder`'s volume under its upload limits ([`limits`]). The
    /// volume's usage is the index totals plus every unfinished upload in the registry.
    fn admit(
        &self,
        folder: &Resolved,
        who: &Uploader,
        size: Option<u64>,
    ) -> Result<limits::Admission> {
        let vol = &folder.vol;
        self.inner.limits.admit(vol, &who.ip, size, || {
            self.ensure_loaded(vol);
            let db = self.db(vol).ok_or(limits::Refusal::NoIndex)?;
            let (bytes, files) = fp_db::root_totals(&db.lock().unwrap())?.unwrap_or((0, 0));
            let mut u = limits::Usage { bytes, files };
            for ((root, _), j) in self.inner.jobs.lock().unwrap().iter() {
                if *root == vol.root {
                    u = u + limits::Usage {
                        bytes: j.size,
                        files: 1,
                    };
                }
            }
            Ok(u)
        })
    }

    /// The JSON handshake. `folder` is the target folder, resolved with write permission.
    pub fn handshake(&self, folder: &Resolved, hs: Handshake, who: &Uploader) -> Result<Reply> {
        let name = names::check_name(&hs.name)?;
        self.note_life(who);
        let hashes = hs
            .hashes
            .iter()
            .map(|h| {
                ChunkHash::parse(h).ok_or_else(|| {
                    Up2kError::invalid(format!("at least one hash is not according to spec: {h:?}"))
                })
            })
            .collect::<Result<Vec<_>>>()?;
        if hashes.len() > proto::MAX_CHUNKS || hashes.len() != chunk_count(hs.size) {
            return Err(Up2kError::invalid(format!(
                "a file of {} bytes has {} chunks, not {}",
                hs.size,
                chunk_count(hs.size),
                hashes.len()
            )));
        }
        let t0 = now();
        // upstream: impossible timestamps become "now"
        let lmod = hs.lmod.filter(|&t| t > 0 && t <= 2 << 36).unwrap_or(t0);

        folder.create_dir_all().map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists | io::ErrorKind::NotADirectory => {
                Up2kError::invalid("some file got your folder name")
            }
            _ => Up2kError::Io(e),
        })?;
        self.ensure_loaded(&folder.vol);
        let dir = folder.rem.as_str().to_owned();
        let purl = purl_of(folder);
        let wark = if hashes.is_empty() {
            Wark::from_metadata(hs.size, lmod, &dir, &name)
        } else {
            Wark::from_hashes(hs.size, &hashes)
        };
        let key: JobKey = (folder.vol.root.clone(), wark.clone());

        // 1. this content is being uploaded already
        if let Some(r) = self.existing_job(&key, &dir, &name, &purl, folder)? {
            return Ok(r);
        }
        let db = self.db(&folder.vol);

        // 1b. no index: this very upload finished a moment ago and the client is confirming
        if db.is_none()
            && let Some(r) = self
                .inner
                .finished
                .lock()
                .unwrap()
                .confirm(&key, folder, &dir, &name, &purl)
        {
            return Ok(r);
        }

        // 2. this content is on the volume already: copy it (a new file, so it is admitted)
        let admit = || self.admit(folder, who, Some(hs.size));
        if !hashes.is_empty()
            && let Some(db) = &db
            && let Some(r) = finish::dedup(
                folder, db, &wark, &name, &purl, hs.size, lmod, hs.replace, who, &admit,
            )?
        {
            return Ok(r);
        }

        // 3. a new upload. The admission is held until the job is in the registry (or, for an
        // empty file, in the index), where the quota counts it from then on.
        let _admitted = admit()?;
        names::check_space(folder, hs.size)?;
        let dirh = folder.open_dir()?;
        let claim = names::claim(&dirh, folder, &name, hs.replace, lmod, t0, who)?;
        let final_name = claim.name.clone();
        if hashes.is_empty() {
            // nothing to send: the claimed (empty) placeholder is the upload; a replaced file
            // gets an empty `.PARTIAL` renamed over it
            let f = if claim.replaces {
                let tmp = names::create_partial(&dirh, folder, &final_name, 0)?;
                let f = dirh.open_with(&tmp, cap_std::fs::OpenOptions::new().write(true))?;
                finish::set_mtime(&f.try_clone()?.into_std(), lmod)?;
                if let Err(e) = dirh.rename(&tmp, &dirh, &final_name) {
                    let _ = dirh.remove_file(&tmp);
                    return Err(e.into());
                }
                f.into_std()
            } else {
                let f = dirh.open_with(&final_name, cap_std::fs::OpenOptions::new().write(true))?;
                let f = f.into_std();
                finish::set_mtime(&f, lmod)?;
                f
            };
            let ino = std::os::unix::fs::MetadataExt::ino(&f.metadata()?);
            if let Some(db) = &db {
                finish::record(db, &dir, &final_name, 0, lmod, ino, Some(&wark), who)?;
            } else {
                self.remember_finished(key, &dir, &final_name, &name, 0, lmod, ino);
            }
            return Ok(Reply {
                name: final_name,
                purl,
                size: 0,
                lmod,
                sprs: true,
                hash: Vec::new(),
                dwrk: wark.as_str().to_owned(),
                wark: wark.as_str().to_owned(),
            });
        }
        let tnam = names::create_partial(&dirh, folder, &final_name, hs.size)?;
        let mut seen = HashSet::new();
        let need: Vec<ChunkHash> = hashes.iter().filter(|h| seen.insert(*h)).cloned().collect();
        let job = Job {
            dir: dir.clone(),
            name: final_name.clone(),
            req_name: name.clone(),
            tnam: tnam.clone(),
            replaces: claim.replaces,
            size: hs.size,
            lmod,
            csz: chunk_size(hs.size),
            hashes,
            need,
            busy: HashSet::new(),
            subc: HashMap::new(),
            up_ip: who.ip.clone(),
            up_by: who.user.clone(),
            life: who.life,
            t0,
            poke: t0,
            persisted: Instant::now(),
            fh: None,
        };
        let reply = job.reply(&purl, &wark);
        let row = job.pending_row(&wark);
        {
            let mut jobs = self.inner.jobs.lock().unwrap();
            if let Some(other) = jobs.get(&key) {
                // a concurrent handshake for the same content won; drop what we created
                let r = if other.targets(&dir, &name) {
                    Ok(other.reply(&purl, &wark))
                } else {
                    Err(elsewhere(folder, other))
                };
                drop(jobs);
                let _ = dirh.remove_file(&tnam);
                if !claim.replaces {
                    let _ = dirh.remove_file(&final_name);
                }
                return r;
            }
            jobs.insert(key, job);
        }
        if let Some(db) = &db
            && let Err(e) = fp_db::uploads::save_pending(&db.lock().unwrap(), &row)
        {
            tracing::warn!("cannot persist upload {}: {e}", row.name);
        }
        tracing::info!(
            ip = who.ip,
            user = who.user.as_deref().unwrap_or("*"),
            "upload started: {}{} ({} bytes)",
            purl,
            final_name,
            hs.size
        );
        Ok(reply)
    }

    fn existing_job(
        &self,
        key: &JobKey,
        dir: &str,
        name: &str,
        purl: &str,
        folder: &Resolved,
    ) -> Result<Option<Reply>> {
        let mut jobs = self.inner.jobs.lock().unwrap();
        let Some(j) = jobs.get_mut(key) else {
            return Ok(None);
        };
        if j.targets(dir, name) {
            j.poke = now();
            return Ok(Some(j.reply(purl, &key.1)));
        }
        Err(elsewhere(folder, j))
    }

    /// Reserve the chunks of one chunk POST. `folder` is the request path, resolved with write
    /// permission; `post_len` is the request's Content-Length.
    pub fn begin(
        &self,
        folder: &Resolved,
        wark: &Wark,
        hdr: &HashHeader,
        subc: Option<u64>,
        post_len: u64,
    ) -> Result<Lease> {
        self.ensure_loaded(&folder.vol);
        let key: JobKey = (folder.vol.root.clone(), wark.clone());
        let mut jobs = self.inner.jobs.lock().unwrap();
        let job = jobs
            .get_mut(&key)
            .filter(|j| j.dir == folder.rem.as_str())
            .ok_or_else(|| Up2kError::invalid("unknown wark; see the server log"))?;
        job.poke = now();

        // expand stitched prefixes against the de-duplicated chunk list (first occurrences)
        let mut chashes = vec![hdr.first.clone()];
        if !hdr.siblings.is_empty() {
            let mut seen = HashSet::new();
            let uniq: Vec<&ChunkHash> = job.hashes.iter().filter(|h| seen.insert(*h)).collect();
            let mut n = uniq.iter().position(|h| **h == hdr.first).ok_or_else(|| {
                Up2kError::invalid(format!("unknown chunk0 [{}]", hdr.first.as_str()))
            })?;
            for prefix in &hdr.siblings {
                n += 1;
                let h = uniq
                    .get(n)
                    .filter(|h| h.as_str().starts_with(prefix.as_str()));
                let h = h.ok_or_else(|| {
                    Up2kError::invalid(format!(
                        "next sibling chunk does not start with expected prefix [{prefix}]"
                    ))
                })?;
                chashes.push((*h).clone());
            }
        }
        for h in &chashes {
            if !job.need.contains(h) {
                return Err(Up2kError::invalid(if job.hashes.contains(h) {
                    format!("already got that ({}) but thanks??", h.as_str())
                } else {
                    format!("unknown chunk wtf: {}", h.as_str())
                }));
            }
            if job.busy.contains(h) {
                let idx = job.hashes.iter().position(|x| x == h).unwrap_or(0);
                return Err(Up2kError::invalid(format!(
                    "that chunk is already being written to:\n  {}\n  {} {}/{}\n  {}",
                    wark.as_str(),
                    h.as_str(),
                    idx,
                    job.hashes.len(),
                    job.name
                )));
            }
        }

        let mut chunks: Vec<Planned> = chashes
            .iter()
            .map(|h| {
                let offsets: Vec<u64> = job
                    .hashes
                    .iter()
                    .enumerate()
                    .filter(|(_, x)| *x == h)
                    .map(|(i, _)| i as u64 * job.csz)
                    .collect();
                let len = job.csz.min(job.size - offsets[0]);
                Planned {
                    hash: h.clone(),
                    offsets,
                    len,
                    at: 0,
                    hasher: Sha512::new(),
                    last: true,
                }
            })
            .collect();
        for w in chunks.windows(2) {
            let gap = w[1].offsets[0] as i64 - w[0].offsets[0] as i64 - job.csz as i64;
            if gap != 0 {
                return Err(Up2kError::invalid(format!(
                    "only sibling chunks can be stitched; gap of {gap} bytes between offsets {} and {} in {}",
                    w[0].offsets[0], w[1].offsets[0], job.name
                )));
            }
        }

        let mut subc_next = None;
        if let Some(sc) = subc {
            let et = "subchunk protocol error; resetting chunk ";
            if chunks.len() > 1 {
                job.subc.remove(&hdr.first);
                return Err(Up2kError::invalid(format!(
                    "{et}[{}]: only a single subchunk can be uploaded in one request; you are sending {} chunks",
                    hdr.first.as_str(),
                    chunks.len()
                )));
            }
            let c = &mut chunks[0];
            let (pofs, hasher) = match job.subc.remove(&c.hash) {
                Some(s) if sc != 0 => s,
                _ => (0, Sha512::new()),
            };
            if pofs != sc {
                return Err(Up2kError::invalid(format!(
                    "{et}[{}]: the expected resume-point was {pofs}, not {sc}",
                    c.hash.as_str()
                )));
            }
            // both values come from the client: checked, see `proto::subchunk_end`
            let end = proto::subchunk_end(sc, post_len, c.len).ok_or_else(|| {
                Up2kError::invalid(format!(
                    "{et}[{}]: subchunk offset ({sc}) plus postsize ({post_len}) exceeds chunksize ({})",
                    c.hash.as_str(),
                    c.len
                ))
            })?;
            c.hasher = hasher;
            c.at = sc;
            c.last = end == c.len;
            if !c.last {
                subc_next = Some(end);
            }
            c.len = post_len;
        } else {
            let want: u64 = chunks.iter().map(|c| c.len).sum();
            if post_len != want {
                return Err(Up2kError::invalid(format!(
                    "incorrect content-length from client: {post_len} bytes, the chunks are {want}"
                )));
            }
        }

        for c in &chunks {
            job.busy.insert(c.hash.clone());
        }
        Ok(Lease {
            up2k: self.clone(),
            key,
            tnam: job.tnam.clone(),
            fh: job.fh.as_ref().map(|h| h.file.clone()),
            chunks,
            subc_next,
            open: true,
        })
    }

    /// Release a lease: unmark its chunks, record the written ones, finish the upload when it
    /// was the last. The file written to is `folder`/`lease.tnam`.
    fn confirm(&self, lease: &mut Lease, folder: &Resolved, written: &[usize]) -> Result<Progress> {
        lease.open = false;
        let mut jobs = self.inner.jobs.lock().unwrap();
        let Some(job) = jobs.get_mut(&lease.key) else {
            return Err(Up2kError::invalid("upload vanished (cancelled?)"));
        };
        for c in &lease.chunks {
            job.busy.remove(&c.hash);
        }
        for &i in written {
            let c = &mut lease.chunks[i];
            match lease.subc_next {
                Some(next) => {
                    // a sub-chunk: keep the running hash for the next piece
                    let h = std::mem::take(&mut c.hasher);
                    job.subc.insert(c.hash.clone(), (next, h));
                }
                None => job.need.retain(|h| *h != c.hash),
            }
        }
        if !job.need.is_empty() {
            let left = job.need.len();
            let persist = (job.persisted.elapsed() >= PERSIST_EVERY).then(|| {
                (
                    lease.key.1.clone(),
                    job.pending_row(&lease.key.1).need,
                    job.poke,
                )
            });
            if persist.is_some() {
                job.persisted = Instant::now();
            }
            drop(jobs);
            if let Some((wark, need, poke)) = persist
                && let Some(db) = self.db(&folder.vol)
                && let Err(e) = fp_db::uploads::update_pending_need(
                    &db.lock().unwrap(),
                    wark.as_str(),
                    &need,
                    poke,
                )
            {
                tracing::warn!("cannot persist upload progress: {e}");
            }
            return Ok(Progress::Left(left));
        }
        if !job.busy.is_empty() {
            // cannot happen (busy chunks are needed ones), but never finish under a writer
            return Ok(Progress::Left(0));
        }
        let job = jobs.remove(&lease.key).expect("present above");
        drop(jobs);
        let db = self.db(&folder.vol);
        let ino = finish::finish(folder, db.as_ref(), &lease.key.1, &job)?;
        if db.is_none() {
            let key = lease.key.clone();
            self.remember_finished(
                key,
                &job.dir,
                &job.name,
                &job.req_name,
                job.size,
                job.lmod,
                ino,
            );
        }
        Ok(Progress::Done)
    }

    /// See [`finished`]: only for volumes without an index.
    #[allow(clippy::too_many_arguments)]
    fn remember_finished(
        &self,
        key: JobKey,
        dir: &str,
        name: &str,
        req_name: &str,
        size: u64,
        lmod: i64,
        ino: u64,
    ) {
        let done = finished::Done {
            dir: dir.to_owned(),
            name: name.to_owned(),
            req_name: req_name.to_owned(),
            size,
            lmod,
            ino,
        };
        self.inner.finished.lock().unwrap().insert(key, done);
    }

    fn release(&self, key: &JobKey, hashes: impl Iterator<Item = ChunkHash>) {
        if let Some(job) = self.inner.jobs.lock().unwrap().get_mut(key) {
            for h in hashes {
                job.busy.remove(&h);
            }
        }
    }

    /// Forget unfinished uploads without activity for `idle` (upstream `--snap-drop`), in every
    /// volume of `vfs` (persisted ones are loaded first, so they expire across restarts). The
    /// empty name reservation is removed, and the `.PARTIAL` too unless it holds data and the
    /// volume has `keep_partial` (then it stays for an admin to recover). Returns how many expired.
    pub fn expire(&self, vfs: &fp_vfs::Vfs, idle: Duration) -> usize {
        for vol in vfs.volumes() {
            self.ensure_loaded(vol);
        }
        let cutoff = now() - idle.as_secs() as i64;
        let gone: Vec<(JobKey, Job)> = {
            let mut jobs = self.inner.jobs.lock().unwrap();
            let keys: Vec<JobKey> = jobs
                .iter()
                .filter(|(_, j)| j.poke < cutoff && j.busy.is_empty())
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| jobs.remove(&k).map(|j| (k, j)))
                .collect()
        };
        for ((root, wark), job) in &gone {
            let Some(vol) = vfs.volumes().find(|v| v.root == *root) else {
                continue; // volume gone from the config: leave its files alone
            };
            if let Some(db) = self.db(vol) {
                let _ = fp_db::uploads::drop_pending(&db.lock().unwrap(), wark.as_str());
            }
            let Some(dir) = vol.locate(&job.dir).ok().and_then(|r| r.open_dir().ok()) else {
                continue;
            };
            // our empty placeholder; a file this upload would have replaced stays
            if !job.replaces && dir.metadata(&job.name).is_ok_and(|m| m.len() == 0) {
                let _ = dir.remove_file(&job.name);
            }
            let chunks = job.hashes.iter().collect::<HashSet<_>>().len();
            // no data ever landed: asked of the disk (the sparse file has no blocks), not of
            // `need`, which is persisted lazily and may lag behind written chunks
            let untouched = dir
                .metadata(&job.tnam)
                .is_ok_and(|m| cap_std::fs::MetadataExt::blocks(&m) == 0);
            // the `.PARTIAL` is this job's alone (handshakes never hand out a taken name)
            let partial = if vol.flags.keep_partial && !untouched {
                "kept"
            } else if dir.remove_file(&job.tnam).is_ok() {
                "removed"
            } else {
                "missing"
            };
            tracing::info!(
                left = job.need.len(),
                chunks,
                partial,
                "abandoned upload expired: /{}",
                join(vol.vpath.as_str(), &join(&job.dir, &job.name))
            );
        }
        gone.len()
    }

    /// Delete the uploads whose `lifetime` is over, in every volume of `vfs` that has one
    /// (upstream's `_check_lifetimes`, "files graduated"). Each goes through [`Up2k::delete`],
    /// like a user's delete; a row whose file is already gone is forgotten instead. Returns how
    /// many went, and when the next one is due (unix seconds), for the caller's next wake-up.
    pub fn graduate(&self, vfs: &fp_vfs::Vfs) -> (usize, Option<i64>) {
        let mut gone = 0;
        let mut next: Option<i64> = None;
        for vol in vfs.volumes() {
            let (Some(life), Some(db)) = (vol.flags.lifetime, self.db(vol)) else {
                continue;
            };
            let life = life.as_secs() as i64;
            let mut n = 0;
            // batches, so a big backlog never holds the index lock for long
            loop {
                let batch =
                    match fp_db::uploads::expired_uploads(&db.lock().unwrap(), life, now(), 100) {
                        Ok(b) => b,
                        Err(e) => {
                            tracing::warn!(
                                "lifetime: cannot read the index of /{}: {e}",
                                vol.vpath.as_str()
                            );
                            break;
                        }
                    };
                if batch.is_empty() {
                    break;
                }
                for (d, name) in batch {
                    let rel = join(&d, &name);
                    let res = vol
                        .locate(&rel)
                        .map_err(|e| e.to_string())
                        .and_then(|r| self.delete(vfs, &r, &mut None).map_err(|e| e.to_string()));
                    if let Err(e) = res {
                        // gone already, or not deletable: forget the row so the sweep moves on
                        tracing::warn!("lifetime: /{}: {e}", join(vol.vpath.as_str(), &rel));
                        let _ = fp_db::uploads::forget_file(&mut db.lock().unwrap(), &d, &name);
                    }
                    n += 1;
                }
            }
            if n > 0 {
                tracing::info!(
                    files = n,
                    "lifetime over: uploads deleted in /{}",
                    vol.vpath.as_str()
                );
            }
            gone += n;
            if let Ok(Some(t)) = fp_db::uploads::next_expiry(&db.lock().unwrap(), life) {
                next = Some(next.map_or(t, |x| x.min(t)));
            }
        }
        (gone, next)
    }

    /// Unfinished uploads, newest first (`?ups`, status pages).
    pub fn unfinished(&self) -> Vec<Unfinished> {
        let mut v: Vec<_> = self
            .inner
            .jobs
            .lock()
            .unwrap()
            .iter()
            .map(|((root, _), j)| Unfinished {
                root: root.clone(),
                dir: j.dir.clone(),
                name: j.name.clone(),
                size: j.size,
                t0: j.t0,
                up_ip: j.up_ip.clone(),
                up_by: j.up_by.clone(),
                chunks: j.hashes.len(),
                left: j.need.len(),
            })
            .collect();
        v.sort_by_key(|u| std::cmp::Reverse(u.t0));
        v
    }

    /// Finished uploads in `vol`'s index since `since`, newest first (see
    /// [`fp_db::uploads::recent_uploads`]); empty without an index.
    pub fn recent_uploads(
        &self,
        vol: &Volume,
        since: i64,
        ip: Option<&str>,
        by: Option<Option<&str>>,
        limit: usize,
    ) -> Result<Vec<fp_db::uploads::RecentUpload>> {
        let Some(db) = self.db(vol) else {
            return Ok(Vec::new());
        };
        Ok(fp_db::uploads::recent_uploads(
            &db.lock().unwrap(),
            since,
            ip,
            by,
            limit,
        )?)
    }
}

fn elsewhere(folder: &Resolved, j: &Job) -> Up2kError {
    // only a place the client can reach is named (a share never learns paths outside it)
    match folder.vpath_of(&join(&j.dir, &j.name)) {
        Some(vsrc) => Up2kError::Later(format!(
            "partial upload exists at a different location; please resume uploading here instead:\n/{vsrc} "
        )),
        None => Up2kError::Later(
            "partial upload of this file exists at a different location; finish or cancel it there first".into(),
        ),
    }
}

/// An upload still in progress.
#[derive(Debug, Clone)]
pub struct Unfinished {
    /// The volume root it belongs to.
    pub root: PathBuf,
    pub dir: String,
    pub name: String,
    pub size: u64,
    pub t0: i64,
    pub up_ip: String,
    pub up_by: Option<String>,
    pub chunks: usize,
    pub left: usize,
}

impl Unfinished {
    /// Percent done, as upstream rounds it.
    pub fn percent(&self) -> usize {
        100 - (self.left * 100) / self.chunks.max(1)
    }
}

/// After a chunk POST.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// Chunks still missing.
    Left(usize),
    /// That was the last one; the file is in place.
    Done,
}

/// One chunk of a POST.
struct Planned {
    hash: ChunkHash,
    /// Every place in the file this chunk goes (a chunk can repeat); written at the first,
    /// copied to the rest.
    offsets: Vec<u64>,
    /// Bytes this POST carries for it.
    len: u64,
    /// Offset within the chunk where this POST starts (sub-chunks).
    at: u64,
    hasher: Sha512,
    /// This POST completes the chunk (always, except for sub-chunks before the last).
    last: bool,
}

/// The chunks of one POST, reserved for writing. Dropping it without [`Lease::write`] frees them.
pub struct Lease {
    up2k: Up2k,
    key: JobKey,
    tnam: String,
    /// The job's open partial file, when it has one.
    fh: Option<Arc<std::fs::File>>,
    chunks: Vec<Planned>,
    subc_next: Option<u64>,
    open: bool,
}

impl Lease {
    /// The partial file to write to (in the POST's folder): the job's open handle, else opened
    /// now and kept for the job's next POSTs (up to [`MAX_OPEN`] uploads at once).
    pub fn file(&mut self, folder: &Resolved) -> io::Result<Arc<std::fs::File>> {
        if let Some(f) = &self.fh {
            return Ok(f.clone());
        }
        let f = Arc::new(
            folder
                .open_dir()?
                .open_with(
                    &self.tnam,
                    cap_std::fs::OpenOptions::new().read(true).write(true),
                )?
                .into_std(),
        );
        self.fh = Some(f.clone());
        let count = &self.up2k.inner.open;
        if count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= MAX_OPEN {
            count.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            return Ok(f);
        }
        let cached = OpenPartial {
            file: f.clone(),
            count: count.clone(),
        };
        let mut jobs = self.up2k.inner.jobs.lock().unwrap();
        if let Some(job) = jobs.get_mut(&self.key).filter(|j| j.fh.is_none()) {
            job.fh = Some(cached);
        }
        Ok(f)
    }

    /// Write the POST body into `file`, verify each chunk, and confirm what was written.
    /// `body` yields the request body in pieces. Chunks before a failure stay written.
    pub fn write<B: AsRef<[u8]>>(
        mut self,
        folder: &Resolved,
        file: &std::fs::File,
        body: impl Iterator<Item = io::Result<B>>,
    ) -> Result<Progress> {
        let mut written = Vec::new();
        let res = write_chunks(&mut self.chunks, file, body, &mut written);
        let confirmed = self.up2k.clone().confirm(&mut self, folder, &written);
        res?;
        confirmed
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.open {
            let hashes: Vec<ChunkHash> = self.chunks.iter().map(|c| c.hash.clone()).collect();
            self.up2k.release(&self.key, hashes.into_iter());
        }
    }
}

fn write_chunks<B: AsRef<[u8]>>(
    chunks: &mut [Planned],
    file: &std::fs::File,
    mut body: impl Iterator<Item = io::Result<B>>,
    written: &mut Vec<usize>,
) -> Result<()> {
    // the body's pieces are used where they are (no copy): `cur[pos..]` is still to be written
    let mut cur: Option<B> = None;
    let mut pos = 0usize;
    let left_in = |cur: &Option<B>, pos: usize| cur.as_ref().map_or(0, |b| b.as_ref().len() - pos);
    for (i, c) in chunks.iter_mut().enumerate() {
        let mut left = c.len;
        let mut ofs = c.offsets[0] + c.at;
        while left > 0 {
            if left_in(&cur, pos) == 0 {
                match body.next() {
                    Some(b) => {
                        cur = Some(b?);
                        pos = 0;
                        continue;
                    }
                    None => {
                        return Err(Up2kError::invalid(
                            "client disconnected or sent less than its content-length",
                        ));
                    }
                }
            }
            let data = cur.as_ref().map_or(&[][..], |b| b.as_ref());
            let n = ((data.len() - pos) as u64).min(left) as usize;
            let piece = &data[pos..pos + n];
            file.write_all_at(piece, ofs)?;
            c.hasher.update(piece);
            pos += n;
            ofs += n as u64;
            left -= n as u64;
        }
        if c.last {
            let got = ChunkHash::from_digest(&std::mem::take(&mut c.hasher).finalize());
            if got != c.hash {
                return Err(Up2kError::invalid(format!(
                    "your chunk got corrupted somehow (received {} bytes); expected vs received hash:\n{}\n{}",
                    c.len,
                    c.hash.as_str(),
                    got.as_str()
                )));
            }
            let full = c.at + c.len;
            for &dst in &c.offsets[1..] {
                copy_within(file, c.offsets[0], dst, full)?;
            }
        }
        written.push(i);
    }
    if left_in(&cur, pos) > 0 || body.next().is_some() {
        return Err(Up2kError::invalid("incorrect content-length from client"));
    }
    Ok(())
}

/// Copy `len` bytes of `file` from `src` to `dst` (a chunk that occurs more than once).
fn copy_within(file: &std::fs::File, src: u64, dst: u64, len: u64) -> io::Result<()> {
    let mut buf = vec![0u8; (len as usize).min(4 << 20)];
    let mut done = 0;
    while done < len {
        let n = ((len - done) as usize).min(buf.len());
        file.read_exact_at(&mut buf[..n], src + done)?;
        file.write_all_at(&buf[..n], dst + done)?;
        done += n as u64;
    }
    Ok(())
}

#[cfg(test)]
mod prop_tests;
#[cfg(test)]
mod tests;

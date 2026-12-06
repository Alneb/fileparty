//! The background indexer: one thread per disk (st_dev), scanning that disk's volumes in turn,
//! then reading media tags of new files.
//!
//! What keeps it from ever blocking an upload (docs/ARCHITECTURE.md, "indexing must never block
//! uploads"):
//! - it holds no lock an upload needs: uploads (phase 4) only touch the database, where WAL and
//!   the scanner's short per-folder transactions keep waits in the milliseconds;
//! - it pauses between folders while [`Indexer::busy`] guards are alive (uploads take one);
//! - its threads run at nice 19 and I/O class IDLE (the I/O class only matters with the BFQ
//!   scheduler; with `none`/`mq-deadline` it is ignored and the pause does the work);
//! - only metadata is read during a scan (size, mtime, inode); content hashing is a separate,
//!   lazy pass afterwards ([`crate::hash`]).
//!
//! Containment: folders are opened through cap-std beneath the volume root, symlinks are not
//! followed or indexed, and ffprobe is handed the already opened file as its stdin, so a symlink
//! swapped in mid-scan cannot point the indexer outside the volume; ffprobe itself runs in the
//! thumbnailer's sandbox and may open nothing else ([`tags::Prober`]).

use cap_std::fs::MetadataExt as _;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cap_std::ambient_authority;
use cap_std::fs::Dir;
use fp_vfs::Vfs;
use rusqlite::{Connection, params};
use serde::Serialize;

use crate::hash::ContentHash;
use crate::tags::{self, Prober};

/// Retry a volume that failed (disk missing, hist not writable) after this long.
const RETRY_FAILED: Duration = Duration::from_secs(600);
/// How long one ffprobe may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);
/// Poll interval while paused for uploads.
const PAUSE_POLL: Duration = Duration::from_millis(200);
/// A pause for uploads is logged once it lasted this long.
const PAUSE_SAY: Duration = Duration::from_secs(2);
/// Long scans and hash passes say how far they are this often (upstream's `scan-pr-r`).
pub(crate) const NOTE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanState {
    Queued,
    Scanning,
    Tagging,
    Hashing,
    Idle,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct VolStatus {
    /// The volumes indexed by this job (vpaths without slashes; several when they share a root).
    pub vols: Vec<String>,
    pub state: ScanState,
    pub files: u64,
    pub dirs: u64,
    /// Files whose tags are still to be read.
    pub untagged: u64,
    /// Files whose content is still to be hashed (not counting `nohash` ones).
    pub unhashed: u64,
    /// Unix seconds of the last finished scan.
    pub last_scan: Option<i64>,
    pub last_error: Option<String>,
}

/// One volume root to index (volumes sharing a root share one job and one index).
#[derive(Debug, Clone)]
pub(crate) struct Job {
    /// Status key: the volumes' vpaths, e.g. `/hdd1`.
    pub label: String,
    /// The same volumes, as vpaths (for lookups by volume).
    pub vols: Vec<String>,
    pub root: PathBuf,
    pub db: PathBuf,
    pub tags: bool,
    /// Folders (relative to the root) not to index: sub-volume mount points and the hist folder.
    pub skip: HashSet<String>,
    pub rescan: Option<Duration>,
    /// `nohash` of the volumes on this root: matching files are never read.
    pub nohash: Vec<fp_config::volflags::Pattern>,
}

pub(crate) struct Ctl {
    busy: AtomicUsize,
    /// Bumped whenever a busy guard is taken: a folder read before a bump may be stale.
    epoch: AtomicU64,
    stop: AtomicBool,
    /// Bumped by `rescan_now`/`stop`; threads wait on it.
    generation: Mutex<u64>,
    cv: Condvar,
    status: Mutex<BTreeMap<String, VolStatus>>,
    /// "paused while uploads run" was logged; "carrying on" is due when they end.
    paused_said: AtomicBool,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Stopped;

impl Ctl {
    /// Between folders/files: return at once unless uploads are running; Err when stopping.
    pub(crate) fn checkpoint(&self) -> Result<(), Stopped> {
        let mut waiting: Option<Instant> = None;
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return Err(Stopped);
            }
            if self.busy.load(Ordering::SeqCst) == 0 {
                if self.paused_said.swap(false, Ordering::Relaxed) {
                    tracing::info!("index: uploads are done, carrying on");
                }
                return Ok(());
            }
            // said once per pause, and only for a real one (not each upload's short hold)
            let t0 = *waiting.get_or_insert_with(Instant::now);
            if t0.elapsed() >= PAUSE_SAY && !self.paused_said.swap(true, Ordering::Relaxed) {
                tracing::info!("index: paused while uploads run");
            }
            std::thread::sleep(PAUSE_POLL);
        }
    }

    /// The epoch to compare against once a folder has been read.
    fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Nothing touched the tree since `e0` and nobody is touching it now.
    fn quiet_since(&self, e0: u64) -> bool {
        self.busy.load(Ordering::SeqCst) == 0 && self.epoch() == e0
    }

    pub(crate) fn set(&self, label: &str, f: impl FnOnce(&mut VolStatus)) {
        if let Some(s) = self.status.lock().unwrap().get_mut(label) {
            f(s);
        }
    }
}

/// Handle to the background indexer. Cheap to clone; dropping it does not stop the threads
/// (call [`Indexer::stop`]).
#[derive(Clone)]
pub struct Indexer {
    ctl: Arc<Ctl>,
}

/// While alive, indexers pause between folders. Uploads hold one.
pub struct BusyGuard(Arc<Ctl>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Indexer {
    /// Start indexing every volume with `e2ds`, without content hashing (see [`Self::start_with`]).
    pub fn start(vfs: &Vfs) -> Indexer {
        Indexer::start_with(vfs, None)
    }

    /// Start indexing every volume with `e2ds`. Volumes on one disk are scanned one after the
    /// other; disks in parallel. With `hasher`, file contents are hashed lazily after each scan.
    pub fn start_with(vfs: &Vfs, hasher: Option<ContentHash>) -> Indexer {
        let jobs = jobs(vfs);
        // found once for every disk's thread; only volumes with `tags` ever use it
        let prober = jobs.iter().any(|j| j.tags).then(Prober::detect).flatten();
        let ctl = Arc::new(Ctl {
            busy: AtomicUsize::new(0),
            epoch: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            paused_said: AtomicBool::new(false),
            generation: Mutex::new(0),
            cv: Condvar::new(),
            status: Mutex::new(
                jobs.iter()
                    .map(|j| {
                        (
                            j.label.clone(),
                            VolStatus {
                                vols: j.vols.clone(),
                                state: ScanState::Queued,
                                files: 0,
                                dirs: 0,
                                untagged: 0,
                                unhashed: 0,
                                last_scan: None,
                                last_error: None,
                            },
                        )
                    })
                    .collect(),
            ),
        });
        let mut by_dev: BTreeMap<u64, Vec<Job>> = BTreeMap::new();
        for j in jobs {
            let dev = std::fs::metadata(&j.root).map_or(0, |m| m.dev());
            by_dev.entry(dev).or_default().push(j);
        }
        for (dev, jobs) in by_dev {
            let ctl = ctl.clone();
            let prober = prober.clone();
            let name = format!("index-{dev:x}");
            let spawned = std::thread::Builder::new()
                .name(name.clone())
                .spawn(move || device_loop(&ctl, jobs, hasher, prober.as_ref()));
            if let Err(e) = spawned {
                tracing::error!("cannot start indexer thread {name}: {e}");
            }
        }
        Indexer { ctl }
    }

    /// Uploads and file operations take this *before* touching the filesystem or the index.
    pub fn busy(&self) -> BusyGuard {
        self.ctl.busy.fetch_add(1, Ordering::SeqCst);
        self.ctl.epoch.fetch_add(1, Ordering::SeqCst);
        BusyGuard(self.ctl.clone())
    }

    pub fn status(&self) -> BTreeMap<String, VolStatus> {
        self.ctl.status.lock().unwrap().clone()
    }

    /// The status of the job indexing volume `vpath` (no slashes), if it is indexed.
    pub fn volume_status(&self, vpath: &str) -> Option<VolStatus> {
        self.ctl
            .status
            .lock()
            .unwrap()
            .values()
            .find(|s| s.vols.iter().any(|v| v == vpath))
            .cloned()
    }

    /// Rescan every volume now (admin `?scan`).
    pub fn rescan_now(&self) {
        for s in self.ctl.status.lock().unwrap().values_mut() {
            s.state = ScanState::Queued;
        }
        *self.ctl.generation.lock().unwrap() += 1;
        self.ctl.cv.notify_all();
    }

    pub fn stop(&self) {
        self.ctl.stop.store(true, Ordering::Relaxed);
        self.rescan_now();
    }

    /// Block until every volume has finished at least one pass (tests, `--index-once`).
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            let st = self.status();
            if st
                .values()
                .all(|s| matches!(s.state, ScanState::Idle | ScanState::Failed))
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }
}

/// One job per distinct volume root with indexing on.
pub(crate) fn jobs(vfs: &Vfs) -> Vec<Job> {
    let mut by_root: BTreeMap<PathBuf, Job> = BTreeMap::new();
    for vol in vfs.volumes().filter(|v| v.flags.index) {
        let db = crate::vol_db_path(vol);
        let job = by_root.entry(vol.root.clone()).or_insert_with(|| Job {
            label: String::new(),
            vols: Vec::new(),
            root: vol.root.clone(),
            db: db.clone(),
            tags: false,
            skip: HashSet::new(),
            rescan: vol.flags.rescan,
            nohash: Vec::new(),
        });
        job.nohash.extend(vol.flags.nohash.clone());
        if !job.label.is_empty() {
            job.label.push_str(", ");
        }
        job.label.push_str(&format!("/{}", vol.vpath.as_str()));
        job.vols.push(vol.vpath.as_str().to_owned());
        job.tags |= vol.flags.tags;
        // Sub-volumes mounted below this one shadow the folders of the same name.
        for other in vfs.volumes() {
            if let Some(rel) = other
                .vpath
                .strip_prefix(&vol.vpath)
                .filter(|r| !r.is_empty())
            {
                job.skip.insert(rel.to_owned());
            }
        }
        // server state below the root (its own hist, the global hist, other volumes' hists)
        job.skip.extend(vol.state_rels.iter().cloned());
    }
    by_root.into_values().collect()
}

pub(crate) fn lower_priority() {
    let tid = rustix::thread::gettid();
    if let Err(e) = rustix::process::setpriority_process(Some(tid), 19) {
        tracing::debug!("indexer: nice failed: {e}");
    }
    let pid = ioprio::Pid::from_raw(rustix::process::Pid::as_raw(Some(tid)));
    if let Err(e) = ioprio::set_priority(
        ioprio::Target::Process(pid),
        ioprio::Priority::new(ioprio::Class::Idle),
    ) {
        tracing::debug!("indexer: ioprio idle failed: {e}");
    }
}

fn device_loop(ctl: &Ctl, jobs: Vec<Job>, hasher: Option<ContentHash>, prober: Option<&Prober>) {
    lower_priority();
    let mut due: Vec<Instant> = vec![Instant::now(); jobs.len()];
    let mut seen_gen = *ctl.generation.lock().unwrap();
    loop {
        // Scan every due volume of this disk first, then read tags, then hash contents: one
        // volume's slow pass must not delay the next volume's (fast, metadata-only) scan.
        let mut scanned = Vec::new();
        for (i, job) in jobs.iter().enumerate() {
            if Instant::now() < due[i] {
                continue;
            }
            match finish(ctl, job, scan_step(ctl, job, hasher.is_some())) {
                Err(Stopped) => return,
                Ok(true) => {
                    due[i] = Instant::now() + job.rescan.unwrap_or(Duration::MAX / 4);
                    scanned.push(job);
                }
                Ok(false) => due[i] = Instant::now() + RETRY_FAILED,
            }
        }
        for job in scanned.iter().filter(|j| j.tags) {
            if finish(ctl, job, tag_step(ctl, job, prober)) == Err(Stopped) {
                return;
            }
        }
        if let Some(h) = hasher {
            for &job in &scanned {
                if finish(ctl, job, hash_step(ctl, job, h)) == Err(Stopped) {
                    return;
                }
            }
        }
        for job in scanned {
            ctl.set(&job.label, |s| {
                if s.state != ScanState::Failed {
                    s.state = ScanState::Idle;
                }
            });
        }
        // Sleep until the next volume is due, a rescan is requested, or we stop.
        let next = due.iter().min().copied().unwrap_or_else(Instant::now);
        let mut g = ctl.generation.lock().unwrap();
        while *g == seen_gen && Instant::now() < next {
            let wait = next.saturating_duration_since(Instant::now());
            g = ctl.cv.wait_timeout(g, wait).unwrap().0;
        }
        if *g != seen_gen {
            seen_gen = *g;
            due.iter_mut().for_each(|d| *d = Instant::now());
        }
        drop(g);
        if ctl.stop.load(Ordering::Relaxed) {
            return;
        }
    }
}

fn scan_step(ctl: &Ctl, job: &Job, hasher: bool) -> Result<(), ScanError> {
    ctl.set(&job.label, |s| s.state = ScanState::Scanning);
    let t0 = Instant::now();
    let c = scan(ctl, job)?;
    let (files, dirs) = (count(&c, "files"), count(&c, "dirs"));
    tracing::info!(
        "index {}: scanned, {files} files in {dirs} folders ({})",
        job.label,
        fp_log::human::duration(t0.elapsed())
    );
    ctl.set(&job.label, |s| {
        s.files = files;
        s.dirs = dirs;
        s.last_scan = Some(now_secs());
        s.last_error = None;
        // tags and hashes still to be read count as work in progress
        s.state = if job.tags {
            ScanState::Tagging
        } else if hasher {
            ScanState::Hashing
        } else {
            ScanState::Idle
        };
    });
    Ok(())
}

fn tag_step(ctl: &Ctl, job: &Job, prober: Option<&Prober>) -> Result<(), ScanError> {
    let prober =
        prober.ok_or_else(|| ScanError::Fail("ffprobe not found: media tags disabled".into()))?;
    let root = open_root(job)?;
    let c = crate::open_rw(&job.db)?;
    tag_pass(ctl, job, &c, &root, prober)
}

fn hash_step(ctl: &Ctl, job: &Job, hasher: ContentHash) -> Result<(), ScanError> {
    let root = open_root(job)?;
    let c = crate::open_rw(&job.db)?;
    crate::hash::hash_pass(ctl, job, &c, &root, hasher)
}

/// Ok(true): done; Ok(false): failed (logged, shown in the status, retried later).
fn finish(ctl: &Ctl, job: &Job, r: Result<(), ScanError>) -> Result<bool, Stopped> {
    match r {
        Ok(()) => Ok(true),
        Err(ScanError::Stopped) => Err(Stopped),
        Err(ScanError::Fail(e)) => {
            tracing::warn!(vol = job.label, "index: {e}");
            ctl.set(&job.label, |s| {
                s.state = ScanState::Failed;
                s.last_error = Some(e);
            });
            Ok(false)
        }
    }
}

fn open_root(job: &Job) -> Result<Dir, ScanError> {
    Dir::open_ambient_dir(&job.root, ambient_authority())
        .map_err(|e| ScanError::Fail(format!("cannot open {}: {e}", job.root.display())))
}

pub(crate) enum ScanError {
    Stopped,
    Fail(String),
}

impl From<Stopped> for ScanError {
    fn from(_: Stopped) -> ScanError {
        ScanError::Stopped
    }
}

impl From<rusqlite::Error> for ScanError {
    fn from(e: rusqlite::Error) -> ScanError {
        ScanError::Fail(format!("database: {e}"))
    }
}

fn count(c: &Connection, table: &str) -> u64 {
    c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
        r.get::<_, i64>(0)
    })
    .map_or(0, |n| n.max(0) as u64)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn secs(t: std::io::Result<cap_std::time::SystemTime>) -> i64 {
    t.ok()
        .and_then(|t| t.into_std().duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

pub(crate) fn join(rel: &str, name: &str) -> String {
    if rel.is_empty() {
        name.to_owned()
    } else {
        format!("{rel}/{name}")
    }
}

pub(crate) fn parent_of(rel: &str) -> Option<&str> {
    if rel.is_empty() {
        None
    } else {
        Some(rel.rsplit_once('/').map_or("", |(p, _)| p))
    }
}

struct FileStat {
    size: u64,
    mtime: i64,
    ino: u64,
}

/// Walk the volume, bringing the index in line with the disk one folder at a time.
fn scan(ctl: &Ctl, job: &Job) -> Result<Connection, ScanError> {
    let root = open_root(job)?;
    if let Some(p) = job.db.parent() {
        std::fs::create_dir_all(p)
            .map_err(|e| ScanError::Fail(format!("cannot create {}: {e}", p.display())))?;
    }
    let mut c = crate::open_rw(&job.db)?;
    let mut stack = vec![String::new()];
    let mut ndirs = 0u64;
    let mut noted = Instant::now();
    while let Some(rel) = stack.pop() {
        ctl.checkpoint()?;
        if noted.elapsed() >= NOTE {
            noted = Instant::now();
            tracing::info!(
                "index {}: scanning, {ndirs} folders so far, now in /{rel}",
                job.label
            );
        }
        let e0 = ctl.epoch();
        let dir = if rel.is_empty() {
            root.try_clone()
        } else {
            root.open_dir(&rel)
        };
        let dir = match dir {
            Ok(d) => d,
            Err(e) => {
                // vanished or unreadable: drop what we knew (the parent's pass re-adds it)
                tracing::debug!(vol = job.label, rel, "index: skipped folder: {e}");
                continue;
            }
        };
        let dmtime = secs(dir.dir_metadata().and_then(|m| m.modified()));
        let mut files: HashMap<String, FileStat> = HashMap::new();
        let mut subdirs: Vec<String> = Vec::new();
        let Ok(entries) = dir.entries() else { continue };
        for e in entries.flatten() {
            let Ok(name) = e.file_name().into_string() else {
                continue; // not UTF-8: not addressable by URL either
            };
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !job.skip.contains(&join(&rel, &name)) {
                    subdirs.push(name);
                }
            } else if ft.is_file()
                && let Ok(m) = e.metadata()
            {
                files.insert(
                    name,
                    FileStat {
                        size: m.len(),
                        mtime: secs(m.modified()),
                        ino: m.ino(),
                    },
                );
            }
            // symlinks, sockets, devices: not indexed
        }
        // An upload or file operation may have changed this folder (and written its own rows)
        // after we read it; then read it again rather than write back a stale view.
        if !apply_dir(&mut c, &rel, dmtime, &files, &subdirs, || {
            ctl.quiet_since(e0)
        })? {
            stack.push(rel);
            continue;
        }
        subdirs.sort_unstable_by(|a, b| b.cmp(a));
        stack.extend(subdirs.into_iter().map(|n| join(&rel, &n)));
        ndirs += 1;
        if ndirs.is_multiple_of(256) {
            ctl.set(&job.label, |s| s.dirs = ndirs);
        }
    }
    update_totals(ctl, &mut c)?;
    Ok(c)
}

/// One folder, one transaction: deletes, updates and inserts files; drops vanished subfolders.
fn apply_dir(
    c: &mut Connection,
    rel: &str,
    mtime: i64,
    files: &HashMap<String, FileStat>,
    subdirs: &[String],
    still_valid: impl Fn() -> bool,
) -> rusqlite::Result<bool> {
    // IMMEDIATE takes the write lock now: writers that change the tree bump the epoch before
    // they touch it and need this lock to write rows, so checking after it is race-free.
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !still_valid() {
        return Ok(false);
    }
    {
        let mut known: HashMap<String, (i64, i64, i64, i64)> = HashMap::new();
        let mut st =
            tx.prepare_cached("SELECT id, name, size, mtime, ino FROM files WHERE dir = ?1")?;
        for row in st.query_map([rel], |r| {
            Ok((
                r.get::<_, String>(1)?,
                (r.get(0)?, r.get(2)?, r.get(3)?, r.get(4)?),
            ))
        })? {
            let (n, v) = row?;
            known.insert(n, v);
        }
        let mut del = tx.prepare_cached("DELETE FROM files WHERE id = ?1")?;
        let mut upd = tx.prepare_cached(
            "UPDATE files SET size = ?2, mtime = ?3, ino = ?4, hash = NULL, tagged = ?5 WHERE id = ?1",
        )?;
        let mut untag = tx.prepare_cached("DELETE FROM tags WHERE file = ?1")?;
        let mut ins = tx.prepare_cached(
            "INSERT INTO files (dir, name, size, mtime, ino, tagged) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (name, &(id, size, mt, ino)) in &known {
            match files.get(name) {
                None => {
                    del.execute([id])?;
                }
                Some(f) if f.size as i64 != size || f.mtime != mt || f.ino as i64 != ino => {
                    upd.execute(params![
                        id,
                        f.size as i64,
                        f.mtime,
                        f.ino as i64,
                        no_tags(name)
                    ])?;
                    untag.execute([id])?;
                }
                Some(_) => {}
            }
        }
        for (name, f) in files {
            if !known.contains_key(name) {
                ins.execute(params![
                    rel,
                    name,
                    f.size as i64,
                    f.mtime,
                    f.ino as i64,
                    no_tags(name)
                ])?;
            }
        }

        let mut st = tx.prepare_cached("SELECT path FROM dirs WHERE parent = ?1")?;
        let had: Vec<String> = st
            .query_map([rel], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for path in had {
            let name = path.rsplit('/').next().unwrap_or(&path);
            if !subdirs.iter().any(|s| s == name) {
                delete_subtree(&tx, &path)?;
            }
        }
        tx.execute(
            "INSERT INTO dirs (path, parent, mtime) VALUES (?1, ?2, ?3)
             ON CONFLICT(path) DO UPDATE SET mtime = excluded.mtime
             WHERE dirs.mtime != excluded.mtime",
            params![rel, parent_of(rel), mtime],
        )?;
    }
    tx.commit()?;
    Ok(true)
}

/// Only audio/video ever get tags, so everything else is born "tagged" and the tag pass
/// never has to visit it.
pub(crate) fn no_tags(name: &str) -> bool {
    !tags::is_media(name)
}

/// Remove a folder and everything below it. `p/` .. `p0` is exactly the set of strings starting
/// with `p/` ('0' follows '/'), so both deletes are index range scans.
///
/// Never the volume root: for `""` the range would miss every top-level folder. Callers (the
/// scanner's vanished subfolders; up2k's rm/mv, which refuse the root before getting here) pass
/// a folder below it, as do the other subtree helpers in `uploads.rs`.
pub(crate) fn delete_subtree(c: &Connection, path: &str) -> rusqlite::Result<()> {
    debug_assert!(
        !path.is_empty(),
        "subtree helpers never take the volume root"
    );
    let lo = format!("{path}/");
    let hi = format!("{path}0");
    c.execute(
        "DELETE FROM files WHERE dir = ?1 OR (dir >= ?2 AND dir < ?3)",
        params![path, lo, hi],
    )?;
    c.execute(
        "DELETE FROM dirs WHERE path = ?1 OR (path >= ?2 AND path < ?3)",
        params![path, lo, hi],
    )?;
    Ok(())
}

/// Recompute recursive folder sizes and file counts. The sums are read without the write lock
/// (WAL readers block nobody); only rows that changed are written, a batch per short
/// transaction with a pause point between batches, so an upload never waits on a whole-volume
/// write (on a 3.4M-file volume that was seconds). An upload landing meanwhile may leave a
/// total slightly stale until the next scan; listings only show it.
fn update_totals(ctl: &Ctl, c: &mut Connection) -> Result<(), ScanError> {
    const BATCH: usize = 512;
    let mut totals: HashMap<String, (i64, i64)> = HashMap::new();
    {
        let mut st = c.prepare("SELECT dir, sum(size), count(*) FROM files GROUP BY dir")?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (dir, size, n) = row?;
            let mut cur = Some(dir.as_str());
            while let Some(d) = cur {
                let e = totals.entry(d.to_owned()).or_default();
                e.0 += size;
                e.1 += n;
                cur = parent_of(d);
            }
        }
    }
    let changed: Vec<(String, i64, i64)> = {
        let mut st = c.prepare("SELECT path, size, nfiles FROM dirs")?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (path, size, n) = row?;
            let want = totals.get(&path).copied().unwrap_or((0, 0));
            if want != (size, n) {
                out.push((path, want.0, want.1));
            }
        }
        out
    };
    for batch in changed.chunks(BATCH) {
        ctl.checkpoint()?;
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        {
            let mut upd =
                tx.prepare_cached("UPDATE dirs SET size = ?2, nfiles = ?3 WHERE path = ?1")?;
            for (path, size, n) in batch {
                upd.execute(params![path, size, n])?;
            }
        }
        tx.commit()?;
    }
    Ok(())
}

/// Read media tags of files not tagged yet, in id order, a batch at a time.
fn tag_pass(
    ctl: &Ctl,
    job: &Job,
    c: &Connection,
    root: &Dir,
    prober: &Prober,
) -> Result<(), ScanError> {
    let untagged = |c: &Connection| {
        c.query_row("SELECT count(*) FROM files WHERE tagged = 0", [], |r| {
            r.get::<_, i64>(0)
        })
        .map_or(0, |n| n.max(0) as u64)
    };
    ctl.set(&job.label, |s| s.untagged = untagged(c));
    let mut last = 0i64;
    let mut probed = 0u64;
    loop {
        ctl.checkpoint()?;
        let batch: Vec<(i64, String, String)> = c
            .prepare_cached(
                "SELECT id, dir, name FROM files WHERE tagged = 0 AND id > ?1 ORDER BY id LIMIT 256",
            )?
            .query_map([last], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let Some(&(max, _, _)) = batch.last() else {
            break;
        };
        last = max;
        let (plain, media): (Vec<_>, Vec<_>) = batch.into_iter().partition(|(_, _, n)| no_tags(n));
        if !plain.is_empty() {
            // rows written before `tagged` was set at insert: one transaction per batch
            let tx = c.unchecked_transaction()?;
            for (id, _, _) in &plain {
                tx.execute("UPDATE files SET tagged = 1 WHERE id = ?1", [id])?;
            }
            tx.commit()?;
        }
        for (id, dir, name) in media {
            ctl.checkpoint()?;
            let f = match root.open(join(&dir, &name)) {
                Ok(f) => f,
                Err(_) => continue, // vanished: the next scan drops it
            };
            // ffprobe reads the very file we opened (containment holds for the child too).
            let found = match prober.probe(f.into_std(), &name, PROBE_TIMEOUT) {
                Ok(t) => t,
                Err(fp_sandbox::RunError::Spawn(e)) => {
                    return Err(ScanError::Fail(format!("cannot run ffprobe: {e}")));
                }
                Err(e) => {
                    tracing::debug!(vol = job.label, dir, name, "index: no tags: {e}");
                    Vec::new()
                }
            };
            if let Err(e) = store_tags(c, id, &found) {
                // e.g. the row went away meanwhile (foreign key): skip it
                tracing::debug!(vol = job.label, dir, name, "index: tags not stored: {e}");
            }
            probed += 1;
            if probed.is_multiple_of(64) {
                ctl.set(&job.label, |s| s.untagged = untagged(c));
            }
        }
    }
    ctl.set(&job.label, |s| s.untagged = 0);
    if probed > 0 {
        tracing::info!("index {}: media tags read from {probed} files", job.label);
    }
    Ok(())
}

fn store_tags(c: &Connection, id: i64, found: &[(String, tags::TagValue)]) -> rusqlite::Result<()> {
    let tx = c.unchecked_transaction()?;
    tx.execute("DELETE FROM tags WHERE file = ?1", [id])?;
    {
        let mut ins = tx.prepare_cached("INSERT INTO tags (file, k, v) VALUES (?1, ?2, ?3)")?;
        for (k, v) in found {
            ins.execute(params![id, k, v])?;
        }
    }
    tx.execute("UPDATE files SET tagged = 1 WHERE id = ?1", [id])?;
    tx.commit()
}

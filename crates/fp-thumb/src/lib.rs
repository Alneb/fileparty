//! Thumbnails: decode (pure Rust in-process, or a sandboxed tool), crop/fit, encode, cache.
//!
//! - One request per thumbnail does the work; concurrent requests for the same one wait for
//!   it (the "waiting room" of upstream, without its global mutex).
//! - A fixed pool of worker threads at nice 10 (their tools inherit it), so thumbnails never
//!   take the CPU from uploads and downloads.
//! - The cache is content-identity keyed: `<hist>/th/<ab>/<cd>/<sha256>.<ext>`, the hash over
//!   the file's volume path, mtime, size and the requested shape. An empty file there means
//!   "tried, no thumbnail" (a damaged file is not retried on every listing). The cleaner drops
//!   entries nobody asked for in `max_age` (a hit refreshes the entry's mtime, once a day).
//!
//! The caller opens the file (beneath the volume or share root: containment stays with the
//! VFS) and hands it over; nothing here takes a path from a request.

pub mod acode;
mod decode;
mod jxl;
pub mod office;
mod render;
mod spec;
pub mod subs;

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

pub use acode::{AudioFmt, Encoders};
pub use fp_config::Acode;
pub use fp_sandbox::{Sandbox, Tools};
pub use spec::{Fit, Kind, OutFmt, Spec, kind_of};
pub use subs::SubsWhat;

#[derive(Debug, thiserror::Error)]
pub enum ThumbError {
    #[error("no decoder for this kind here")]
    Unsupported,
    #[error("picture too large")]
    TooLarge,
    #[error("{0}")]
    Decode(String),
    #[error("{0}")]
    Tool(String),
    #[error("timed out")]
    Timeout,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl From<fp_sandbox::RunError> for ThumbError {
    fn from(e: fp_sandbox::RunError) -> ThumbError {
        use fp_sandbox::RunError;
        match e {
            RunError::Spawn(m) => ThumbError::Tool(m),
            RunError::Failed(m) => ThumbError::Decode(m),
            RunError::Timeout => ThumbError::Timeout,
            RunError::TooLarge => ThumbError::Decode("tool output too large".into()),
        }
    }
}

/// Server-wide knobs (per-volume ones come with each [`Job`]).
#[derive(Debug, Clone)]
pub struct Settings {
    pub workers: usize,
    /// Wall-clock limit of one external tool run.
    pub timeout: Duration,
    pub sandbox: Sandbox,
    pub tools: Tools,
    pub office: Option<office::Render>,
    /// Audio transcoding (`?th=opus` …); its encoders are probed on first use.
    pub acode: Acode,
    encoders: acode::Probed,
    jxl: jxl::Jxl,
}

impl Settings {
    /// Discover the tools and the sandbox; `workers` 0 = half the cores, at most 4.
    pub fn detect(workers: usize, office: Option<office::Render>) -> Settings {
        let tools = Tools::discover();
        let sandbox = Sandbox::probe(tools.ffmpeg.as_deref().or(tools.pdftoppm.as_deref()));
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        Settings {
            workers: if workers == 0 {
                (cores / 2).clamp(1, 4)
            } else {
                workers
            },
            timeout: Duration::from_secs(60),
            sandbox,
            tools,
            office,
            acode: Acode::default(),
            encoders: acode::Probed::default(),
            jxl: jxl::Jxl::default(),
        }
    }

    pub fn with_acode(mut self, acode: Acode) -> Settings {
        self.acode = acode;
        self
    }

    /// `th-no-jxl`: no JPEG XL thumbnails even when ffmpeg could make them.
    pub fn with_jxl(mut self, allowed: bool) -> Settings {
        self.jxl.allowed = allowed;
        self
    }

    /// Whether `?th=x` is answered (allowed, and ffmpeg has libjxl; probed on first use).
    pub fn can_jxl(&self) -> bool {
        self.jxl.available(&self.sandbox, &self.tools)
    }

    /// What the stock UI's player may offer: (any transcode, to flac, to wav).
    pub fn audio_offer(&self) -> (bool, bool, bool) {
        let some = |f| self.audio_format(f) == Some(f);
        (
            some(AudioFmt::Opus) || some(AudioFmt::Mp3),
            some(AudioFmt::Flac),
            some(AudioFmt::Wav),
        )
    }

    /// What a request for `want` gets here (see [`acode::choose`]); `None` = no transcode.
    pub fn audio_format(&self, want: AudioFmt) -> Option<AudioFmt> {
        if !self.acode.enabled {
            return None;
        }
        let enc = self.encoders.get(&self.sandbox, &self.tools);
        acode::choose(want, &self.acode, &enc)
    }

    /// Whether this server can make a thumbnail of `kind` at all.
    pub fn can(&self, kind: Kind) -> bool {
        match kind {
            Kind::Raster(_) | Kind::Jxl | Kind::Svg | Kind::Office | Kind::Raw | Kind::Comic => {
                true
            }
            Kind::MediaImage | Kind::Video | Kind::Audio => self.tools.ffmpeg.is_some(),
            Kind::Pdf => self.tools.pdftoppm.is_some(),
        }
    }
}

/// One thumbnail request.
pub struct Job {
    /// The volume's `hist` folder; the cache is `<hist>/th`.
    pub hist: PathBuf,
    /// The file's path inside its volume (cache identity; shares map to the same entry).
    pub rel: String,
    pub file: File,
    pub kind: Kind,
    pub ext: String,
    pub spec: Spec,
    /// The volume's box (`th-size`) before the spec's scale.
    pub size: (u32, u32),
    /// The volume's quality (`th-qv`, 10–90).
    pub quality: u8,
    /// A song's picture: cover or spectrogram (`th_spec_p`), and the spectrogram's scale.
    pub spectro: fp_config::Spectro,
    pub spectro_log: bool,
}

/// One transcode request ([`Thumber::audio`]).
pub struct AudioJob {
    pub hist: PathBuf,
    /// The file's path inside its volume (cache identity).
    pub rel: String,
    pub file: File,
    /// Decided by [`Settings::audio_format`].
    pub fmt: AudioFmt,
}

/// One subtitle request ([`Thumber::subs`]).
pub struct SubsJob {
    pub hist: PathBuf,
    /// The file's path inside its volume (cache identity).
    pub rel: String,
    pub file: File,
    pub what: SubsWhat,
}

/// A cached subtitle list or track, ready to send.
#[derive(Debug, Clone)]
pub struct Subs {
    pub path: PathBuf,
    pub what: SubsWhat,
    pub etag: String,
}

/// A cached transcode, ready to send (with byte ranges).
#[derive(Debug, Clone)]
pub struct Audio {
    pub path: PathBuf,
    pub fmt: AudioFmt,
    pub etag: String,
}

/// A cached thumbnail, ready to send.
#[derive(Debug, Clone)]
pub struct Thumb {
    pub path: PathBuf,
    pub fmt: OutFmt,
    /// Changes whenever the source or the shape does (the cache file name).
    pub etag: String,
}

/// The two caches under `<hist>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cache {
    /// `th/`: thumbnails (`th-maxage`).
    Thumbs,
    /// `ac/`: transcodes (`ac-maxage`).
    Audio,
}

impl Cache {
    fn dir(self) -> &'static str {
        match self {
            Cache::Thumbs => "th",
            Cache::Audio => "ac",
        }
    }
}

/// A finished cache entry (the kind of thing is known to whoever asked).
#[derive(Debug, Clone)]
struct Made {
    path: PathBuf,
    etag: String,
}

type Waiters = Vec<oneshot::Sender<Option<Made>>>;
type Busy = Mutex<HashMap<PathBuf, Waiters>>;

enum Task {
    Thumb(Job),
    Audio(AudioJob),
    Subs(SubsJob),
}

struct Work {
    task: Task,
    out: PathBuf,
    etag: String,
}

impl Work {
    fn rel(&self) -> &str {
        match &self.task {
            Task::Thumb(j) => &j.rel,
            Task::Audio(j) => &j.rel,
            Task::Subs(j) => &j.rel,
        }
    }
}

pub struct Thumber {
    settings: Arc<Settings>,
    busy: Arc<Busy>,
    /// Thumbnails; transcodes have their own, smaller pool: a minute-long transcode must not
    /// hold up a page of thumbnails.
    queue: Mutex<mpsc::Sender<Work>>,
    audio_queue: Mutex<mpsc::Sender<Work>>,
}

/// `n` worker threads named `<name>-<i>` taking work from one queue.
fn pool(name: &str, n: usize, busy: &Arc<Busy>, settings: &Arc<Settings>) -> mpsc::Sender<Work> {
    let (tx, rx) = mpsc::channel::<Work>();
    let rx = Arc::new(Mutex::new(rx));
    for i in 0..n {
        let (rx, busy, settings) = (rx.clone(), busy.clone(), settings.clone());
        std::thread::Builder::new()
            .name(format!("{name}-{i}"))
            .spawn(move || worker(&rx, &busy, &settings))
            .expect("spawn thumbnail worker");
    }
    tx
}

impl Thumber {
    pub fn new(settings: Settings) -> Thumber {
        let settings = Arc::new(settings);
        let busy: Arc<Busy> = Arc::default();
        let tx = pool("thumb", settings.workers, &busy, &settings);
        let atx = pool("acode", settings.workers.min(2), &busy, &settings);
        if settings.acode.enabled && settings.tools.ffmpeg.is_some() {
            // probe the encoders now (a few ffmpeg runs), not on the first player request
            let s = settings.clone();
            let _ = std::thread::Builder::new()
                .name("acode-probe".into())
                .spawn(move || s.audio_format(AudioFmt::Opus));
        }
        tracing::info!(
            "thumbnails: {} workers, sandbox: {}, ffmpeg: {}, pdftoppm: {}, office render: {}",
            settings.workers,
            settings.sandbox.name(),
            found(&settings.tools.ffmpeg),
            found(&settings.tools.pdftoppm),
            settings.office.as_ref().map_or("off", |_| "euro-office"),
        );
        Thumber {
            settings,
            busy,
            queue: Mutex::new(tx),
            audio_queue: Mutex::new(atx),
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The thumbnail, made now if it is not cached; `None` when there is none.
    pub async fn get(&self, job: Job) -> Option<Thumb> {
        let meta = job.file.metadata().ok()?;
        let (out, etag) = cache_path(&job, &meta);
        let fmt = job.spec.fmt;
        let made = self
            .obtain(Task::Thumb(job), out, etag, &self.queue)
            .await?;
        Some(Thumb {
            path: made.path,
            fmt,
            etag: made.etag,
        })
    }

    /// The file's first audio stream transcoded to `job.fmt`, made now if it is not cached;
    /// `None` when it cannot be (no audio stream, a damaged file, too long).
    pub async fn audio(&self, job: AudioJob) -> Option<Audio> {
        let meta = job.file.metadata().ok()?;
        let (out, etag) = audio_cache_path(&job, &meta, &self.settings.acode);
        let fmt = job.fmt;
        let made = self
            .obtain(Task::Audio(job), out, etag, &self.audio_queue)
            .await?;
        Some(Audio {
            path: made.path,
            fmt,
            etag: made.etag,
        })
    }

    /// A video's text subtitle list or one track as WebVTT, made now if not cached (by the
    /// transcode pool); `None` when there is none. Dropping the future does not stop the run:
    /// a later request finds it cached, or joins it while it still runs.
    pub async fn subs(&self, job: SubsJob) -> Option<Subs> {
        let meta = job.file.metadata().ok()?;
        let (out, etag) = subs_cache_path(&job, &meta);
        let what = job.what;
        let made = self
            .obtain(Task::Subs(job), out, etag, &self.audio_queue)
            .await?;
        Some(Subs {
            path: made.path,
            what,
            etag: made.etag,
        })
    }

    /// The cache entry `out`: as cached, or made by `queue` (concurrent askers wait for the
    /// one run).
    async fn obtain(
        &self,
        task: Task,
        out: PathBuf,
        etag: String,
        queue: &Mutex<mpsc::Sender<Work>>,
    ) -> Option<Made> {
        if let Some(t) = cached(&out, &etag) {
            return t;
        }
        let (tx, rx) = oneshot::channel();
        let joined = {
            let mut busy = self.busy.lock().unwrap();
            match busy.get_mut(&out) {
                Some(w) => {
                    w.push(tx);
                    true
                }
                None => {
                    busy.insert(out.clone(), vec![tx]);
                    false
                }
            }
        };
        if joined {
            return rx.await.ok().flatten();
        }
        let work = Work {
            task,
            out: out.clone(),
            etag,
        };
        if queue.lock().unwrap().send(work).is_err() {
            self.busy.lock().unwrap().remove(&out);
            return None;
        }
        rx.await.ok().flatten()
    }

    /// Delete cache entries not used for `max_age`, in every given `hist`; returns how many.
    pub fn clean(hists: &[PathBuf], cache: Cache, max_age: Duration) -> usize {
        let cutoff = SystemTime::now() - max_age;
        let mut n = 0;
        for h in hists {
            n += clean_dir(&h.join(cache.dir()), cutoff, 0);
        }
        n
    }
}

fn found(p: &Option<PathBuf>) -> &'static str {
    if p.is_some() { "yes" } else { "not found" }
}

fn worker(rx: &Mutex<mpsc::Receiver<Work>>, busy: &Busy, s: &Settings) {
    let tid = rustix::thread::gettid();
    let _ = rustix::process::setpriority_process(Some(tid), 10);
    loop {
        let Ok(w) = rx.lock().unwrap().recv() else {
            return;
        };
        // A decoder bug must not leave the waiters hanging: a panic is "no thumbnail".
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &w.task {
            Task::Thumb(j) => make(j, &w, s),
            Task::Audio(j) => make_audio(j, &w, s),
            Task::Subs(j) => make_subs(j, &w, s),
        }))
        .unwrap_or_else(|_| {
            tracing::warn!("thumb {}: decoder panicked", w.rel());
            let _ = store(&w.out, &[]);
            None
        });
        let waiters = busy.lock().unwrap().remove(&w.out).unwrap_or_default();
        for tx in waiters {
            let _ = tx.send(res.clone());
        }
    }
}

/// Make one thumbnail and store it (or the "none" marker).
fn make(j: &Job, w: &Work, s: &Settings) -> Option<Made> {
    let bx = (j.size.0 * j.spec.scale, j.size.1 * j.spec.scale);
    // Decode at twice the box: enough for a sharp crop, cheap for the tools.
    let want = bx.0.max(bx.1) * 2;
    let env = decode::Env {
        sandbox: &s.sandbox,
        tools: &s.tools,
        timeout: s.timeout,
        want,
        office: s.office.as_ref(),
        ext: &j.ext,
        audio: decode::AudioPic {
            spectro: j.spectro,
            log: j.spectro_log,
            size: bx,
        },
    };
    let started = std::time::Instant::now();
    let file = j.file.try_clone().map_err(ThumbError::from);
    // `?th=p` on a song is upstream's waveform for the player's seek bar, kept at its own
    // size (not fitted to the box); any other picture goes through the box.
    let res = if j.is_waveform() {
        file.and_then(|f| decode::waveform(f, &env))
            .and_then(|img| render::encode(img.into_rgba8(), OutFmt::Png, j.quality))
    } else {
        file.and_then(|f| decode::decode(j.kind, f, &env))
            .and_then(|img| render::render(img, bx, j.spec.fit, j.spec.fmt, j.quality))
            .and_then(|png_or_final| match j.spec.fmt {
                OutFmt::Jxl => {
                    jxl::encode(&png_or_final, j.quality, &s.sandbox, &s.tools, s.timeout)
                }
                _ => Ok(png_or_final),
            })
    };
    let data = match res {
        Ok(d) => {
            tracing::debug!("thumb {} ({:?}) in {:?}", j.rel, j.kind, started.elapsed());
            d
        }
        // Passing trouble (I/O, the converter unreachable) is retried on the next request;
        // the file's own fault is remembered as "none".
        Err(e @ (ThumbError::Io(_) | ThumbError::Tool(_))) => {
            tracing::warn!("thumb {}: {e}", j.rel);
            return None;
        }
        Err(e) => {
            if matches!(e, ThumbError::Timeout) {
                tracing::warn!("thumb {}: {e}", j.rel);
            } else {
                tracing::debug!("thumb {}: {e}", j.rel);
            }
            Vec::new()
        }
    };
    if let Err(e) = store(&w.out, &data) {
        tracing::warn!("thumb cache {}: {e}", w.out.display());
        return None;
    }
    (!data.is_empty()).then(|| Made {
        path: w.out.clone(),
        etag: w.etag.clone(),
    })
}

/// Make one transcode: the tool writes straight into a temporary file beside the entry, which
/// is renamed into place when complete (or left empty: "none").
fn make_audio(j: &AudioJob, w: &Work, s: &Settings) -> Option<Made> {
    let what = format!("transcode {} to {}", j.rel, j.fmt.extension());
    make_file(w, &what, |out| {
        acode::transcode(&j.file, j.fmt, &s.acode, &s.sandbox, &s.tools, out)
    })
}

fn make_subs(j: &SubsJob, w: &Work, s: &Settings) -> Option<Made> {
    match j.what {
        SubsWhat::List => {
            let what = format!("subtitle list of {}", j.rel);
            make_file(w, &what, |mut out| {
                let json = subs::list(&j.file, &s.sandbox, &s.tools, s.acode.timeout)?;
                out.write_all(&json)?;
                Ok(json.len() as u64)
            })
        }
        SubsWhat::Track(n) => {
            let what = format!("subtitle {n} of {}", j.rel);
            make_file(w, &what, |out| {
                subs::extract(&j.file, n, &s.sandbox, &s.tools, out)
            })
        }
    }
}

/// Run `run` into a temporary file beside `w.out` and keep it as the cache entry. Passing trouble
/// (I/O, the tool, a timeout) is retried on the next request; anything else, or no output, is
/// stored as "none" (an empty entry).
fn make_file(
    w: &Work,
    what: &str,
    run: impl FnOnce(&File) -> Result<u64, ThumbError>,
) -> Option<Made> {
    let started = std::time::Instant::now();
    let res = (|| {
        let dir = w.out.parent().expect("cache path has a parent");
        std::fs::create_dir_all(dir)?;
        let tmp = tempfile::NamedTempFile::new_in(dir)?;
        let n = run(tmp.as_file())?;
        Ok::<_, ThumbError>((tmp, n))
    })();
    match res {
        Ok((tmp, n)) if n > 0 => {
            tracing::info!("{what}: {n} bytes in {:.1?}", started.elapsed());
            if let Err(e) = tmp.persist(&w.out) {
                tracing::warn!("cache {}: {}", w.out.display(), e.error);
                return None;
            }
            Some(Made {
                path: w.out.clone(),
                etag: w.etag.clone(),
            })
        }
        Err(e @ (ThumbError::Io(_) | ThumbError::Tool(_) | ThumbError::Timeout)) => {
            tracing::warn!("{what}: {e}");
            None
        }
        other => {
            if let Err(e) = other {
                tracing::info!("{what}: {e}");
            }
            let _ = store(&w.out, &[]);
            None
        }
    }
}

/// Write via a temporary file and rename: readers never see half a thumbnail.
fn store(out: &Path, data: &[u8]) -> std::io::Result<()> {
    let dir = out.parent().expect("cache path has a parent");
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    tmp.persist(out).map_err(|e| e.error)?;
    Ok(())
}

/// `<hist>/<th|ac>/<ab>/<cd>/<sha256(key)>.<ext>` and the ETag (half the hash).
fn hashed_path(hist: &Path, cache: Cache, key: &str, ext: &str) -> (PathBuf, String) {
    let hex: String = Sha256::digest(key.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let path = hist
        .join(cache.dir())
        .join(&hex[..2])
        .join(&hex[2..4])
        .join(format!("{hex}.{ext}"));
    (path, hex[..32].to_owned())
}

fn audio_cache_path(j: &AudioJob, meta: &std::fs::Metadata, cfg: &Acode) -> (PathBuf, String) {
    use std::os::unix::fs::MetadataExt;
    let key = format!(
        "v1\0{}\0{}.{}\0{}\0{}\0{}",
        j.rel,
        meta.mtime(),
        meta.mtime_nsec(),
        meta.len(),
        j.fmt.extension(),
        acode::quality_key(j.fmt, cfg)
    );
    hashed_path(&j.hist, Cache::Audio, &key, j.fmt.extension())
}

fn subs_cache_path(j: &SubsJob, meta: &std::fs::Metadata) -> (PathBuf, String) {
    use std::os::unix::fs::MetadataExt;
    let key = format!(
        "subs1\0{}\0{}.{}\0{}\0{}",
        j.rel,
        meta.mtime(),
        meta.mtime_nsec(),
        meta.len(),
        j.what.key()
    );
    hashed_path(&j.hist, Cache::Audio, &key, j.what.extension())
}

impl Job {
    /// `?th=p` on a song: the waveform, not a thumbnail.
    pub fn is_waveform(&self) -> bool {
        self.kind == Kind::Audio && self.spec.fmt == OutFmt::Png
    }

    /// What a song's picture depends on besides the file and the shape ("" for anything else).
    fn audio_key(&self) -> String {
        match self.kind {
            _ if self.is_waveform() => "\0wave1".into(),
            Kind::Audio => format!(
                "\0{:?}{}",
                self.spectro,
                if self.spectro_log { "log" } else { "" }
            ),
            _ => String::new(),
        }
    }
}

fn cache_path(j: &Job, meta: &std::fs::Metadata) -> (PathBuf, String) {
    use std::os::unix::fs::MetadataExt;
    let key = format!(
        "v1\0{}\0{}.{}\0{}\0{}\0{}x{}\0q{}{}",
        j.rel,
        meta.mtime(),
        meta.mtime_nsec(),
        meta.len(),
        j.spec.key(),
        j.size.0,
        j.size.1,
        j.quality,
        j.audio_key()
    );
    hashed_path(&j.hist, Cache::Thumbs, &key, j.spec.fmt.extension())
}

/// `Some(Some)` = made, `Some(None)` = known to have none, `None` = not made yet.
fn cached(out: &Path, etag: &str) -> Option<Option<Made>> {
    let meta = std::fs::metadata(out).ok()?;
    if meta.len() == 0 {
        return Some(None);
    }
    poke(out, &meta);
    Some(Some(Made {
        path: out.to_owned(),
        etag: etag.to_owned(),
    }))
}

/// Mark an entry as used (its mtime), at most once a day.
fn poke(p: &Path, meta: &std::fs::Metadata) {
    let stale = meta
        .modified()
        .ok()
        .and_then(|m| m.elapsed().ok())
        .is_some_and(|age| age > Duration::from_secs(86_400));
    if stale && let Ok(f) = File::options().write(true).open(p) {
        let _ = f.set_modified(SystemTime::now());
    }
}

fn clean_dir(dir: &Path, cutoff: SystemTime, depth: u32) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0;
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_dir() && depth < 2 {
            n += clean_dir(&p, cutoff, depth + 1);
            let _ = std::fs::remove_dir(&p); // only if now empty
        } else if ft.is_file()
            && e.metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .is_some_and(|m| m < cutoff)
            && std::fs::remove_file(&p).is_ok()
        {
            n += 1;
        }
    }
    n
}

pub(crate) fn random_token() -> String {
    use base64::Engine;
    let b: [u8; 24] = rand::random();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

#[cfg(test)]
mod tests;

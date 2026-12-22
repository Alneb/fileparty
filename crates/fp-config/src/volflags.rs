//! Volume flags, typed.
//!
//! Upstream keeps volflags as a string→anything dict and reads them all over the code base. Here
//! each known flag parses into one [`VolFlag`] variant; the effective [`VolFlags`] of a volume is
//! `VolFlags::default()`, then the global defaults, then the volume's own flags, applied in order.
//! A flag nobody reads cannot be set, and a typo is a startup warning instead of a silent no-op.

use std::path::PathBuf;
use std::time::Duration;

/// A regex compared by its source text (so configs can be compared in tests).
#[derive(Debug, Clone)]
pub struct Pattern(pub regex::Regex);

impl PartialEq for Pattern {
    fn eq(&self, o: &Self) -> bool {
        self.0.as_str() == o.0.as_str()
    }
}
impl Eq for Pattern {}

/// How filesystem paths below a volume root are opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Containment {
    /// Default: every open is resolved beneath the volume root by the kernel (openat2
    /// `RESOLVE_BENEATH`); symlinks are fine as long as they stay inside the volume.
    #[default]
    Beneath,
    /// Opt-out (`follow-symlinks`): symlinks may lead anywhere the process can read. Named so the
    /// danger is visible in the config.
    FollowSymlinks,
}

/// Thumbnail settings of a volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumbFlags {
    /// `-dthumb` (global `no-thumb` turns it off everywhere).
    pub enabled: bool,
    /// `-dvthumb`: video frames (ffmpeg).
    pub video: bool,
    /// `-dithumb`: pictures, PDFs and office previews.
    pub images: bool,
    /// `thsize` (global `th-size`): the box, before the client's 3x.
    pub size: (u32, u32),
    /// `th_qv` (global `th-qv`): WebP quality 10–90 (JPEG gets more).
    pub quality: u8,
    /// `crop` (global `th-crop`, `th-no-crop`): fill the box by default instead of fitting.
    pub crop: bool,
    /// `th_spec_p` (global `th-spec-p`): a song's picture is its cover or a spectrogram.
    pub spectro: Spectro,
    /// `th_spec_fl` (global `th-spec-fl`): spectrograms on a logarithmic frequency scale.
    pub spectro_log: bool,
    /// `th_pregen` (global `th-pregen`): the shapes made for every file at startup.
    pub pregen: PregenSet,
}

/// The thumbnail shapes to make ahead of time (upstream `th-pregen`, e.g. `w,wf,w3,x`): each a
/// `?th=` value `<j|w|p|x>[f][3]`. A set of the 16 possible shapes, so the flags stay `Copy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PregenSet(u16);

const PREGEN_FMTS: [char; 4] = ['j', 'w', 'p', 'x'];

impl PregenSet {
    pub fn parse(v: &str) -> Result<PregenSet, String> {
        let mut bits = 0u16;
        for t in v.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            let mut c = t.chars();
            let fmt = c
                .next()
                .and_then(|f| PREGEN_FMTS.iter().position(|&x| x == f));
            let rest: String = c.collect();
            let (Some(fmt), Some(shape)) =
                (fmt, ["", "f", "3", "f3"].iter().position(|r| *r == rest))
            else {
                return Err(format!(
                    "{t:?}: expected j, w, p or x, then optionally f and/or 3 (e.g. wf3)"
                ));
            };
            bits |= 1 << (fmt * 4 + shape);
        }
        Ok(PregenSet(bits))
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The `?th=` values, in a stable order.
    pub fn specs(self) -> impl Iterator<Item = String> {
        (0..16)
            .filter(move |i| self.0 & (1 << i) != 0)
            .map(|i| format!("{}{}", PREGEN_FMTS[i / 4], ["", "f", "3", "f3"][i % 4]))
    }
}

/// What a song's thumbnail is (upstream `th_spec_p` 0–2, default 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Spectro {
    /// 0: the embedded cover only; a song without one has no picture.
    Never,
    /// 1: the embedded cover, else a spectrogram.
    #[default]
    NoCover,
    /// 2: always the spectrogram.
    Always,
}

impl Spectro {
    pub fn parse(v: &str) -> Result<Spectro, String> {
        Ok(match v.trim() {
            "0" => Spectro::Never,
            "1" => Spectro::NoCover,
            "2" => Spectro::Always,
            v => {
                return Err(format!(
                    "{v:?}: expected 0 (cover only), 1 (cover, else spectrogram) or 2 (spectrogram)"
                ));
            }
        })
    }
}

impl Default for ThumbFlags {
    fn default() -> Self {
        ThumbFlags {
            enabled: true,
            video: true,
            images: true,
            size: (320, 256),
            quality: 40,
            crop: true,
            spectro: Spectro::NoCover,
            spectro_log: false,
            pregen: PregenSet::default(),
        }
    }
}

/// A per-file size range in bytes (`sz: 1k-3m`), inclusive. `max: None` = no upper bound
/// (upstream writes `sz: 1k-0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizeRange {
    pub min: u64,
    pub max: Option<u64>,
}

/// "At most `max` within the last `span`", per client IP (`maxn: 250,600`, `maxb: 1g,300`).
/// Both are nonzero: a zero `max` is spelled `-maxn`, and a zero span would count nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub max: u64,
    pub span: Duration,
}

/// Opt-in upload limits: the refusing half of upstream's `Lim` (its redirecting half, `nosub`,
/// `rotn` and `rotf`, is not ported). All off by default; enforced by fp-up2k for every new
/// file (up2k handshake, dedup copy, PUT, multipart, text save, WebDAV PUT).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UploadLimits {
    /// `sz`: every file's size must be in this range.
    pub size: Option<SizeRange>,
    /// `maxn`: new files per client IP within a time window.
    pub files_per_ip: Option<Window>,
    /// `maxb`: bytes per client IP within a time window.
    pub bytes_per_ip: Option<Window>,
    /// `vmaxb`: the volume may hold at most this many bytes (index totals plus unfinished
    /// uploads). Needs `e2ds`: the index is what counts (a config error otherwise).
    pub vol_bytes: Option<u64>,
    /// `vmaxn`: the volume may hold at most this many files. Needs `e2ds`, like `vmaxb`.
    pub vol_files: Option<u64>,
}

impl UploadLimits {
    /// Nothing to check: uploads skip the limiter entirely.
    pub fn is_off(&self) -> bool {
        *self == UploadLimits::default()
    }

    /// A volume quota is set (it needs the index).
    pub fn has_quota(&self) -> bool {
        self.vol_bytes.is_some() || self.vol_files.is_some()
    }
}

/// `e2v` / `e2vu` / `e2vp`: once after each start, re-read every indexed file and compare its
/// content hash with the index's (finds bit rot, or files changed by something that kept their
/// size and mtime). One enum rather than three switches: the modes are steps of one setting,
/// ordered, and combining flags keeps the strongest (upstream: `e2vp` quits before `e2vu`
/// would update).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Verify {
    #[default]
    Off,
    /// `e2v`: log every mismatch and a summary.
    Report,
    /// `e2vu`: also store the new hash (the file on disk is taken as the truth).
    Update,
    /// `e2vp`: log, then quit the server with an error once the volume is checked.
    Quit,
}

/// A share of something, 1–100 %: zero would make a scrub that never checks anything, so it is
/// not representable (parse rejects it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Percent(u8);

impl Percent {
    pub const ALL: Percent = Percent(100);

    pub fn parse(v: &str) -> Result<Percent, String> {
        let n: u8 = v
            .trim()
            .trim_end_matches('%')
            .trim()
            .parse()
            .map_err(|_| format!("{v:?} is not a percentage (1-100)"))?;
        if (1..=100).contains(&n) {
            Ok(Percent(n))
        } else {
            Err(format!("{v:?}: a percentage must be 1-100"))
        }
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

/// How much `e2v` checks per run and how often it runs (snapraid-style scrub): each run
/// verifies `share` of the volume's bytes, least recently verified files first, at start and
/// then every `every`. Without `scrub`: everything, once per start (upstream `e2v`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scrub {
    pub share: Percent,
    pub every: Option<Duration>,
}

impl Default for Scrub {
    fn default() -> Scrub {
        Scrub {
            share: Percent::ALL,
            every: None,
        }
    }
}

/// The effective flags of one volume.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VolFlags {
    /// `e2ds`: keep a file index (scan the volume, track uploads).
    pub index: bool,
    /// `e2ts`: also read media tags into the index.
    pub tags: bool,
    /// `e2v`/`e2vu`/`e2vp`: verify content hashes after each start.
    pub verify: Verify,
    /// `scrub` / `scrub_every`: how much each verify run checks, and how often it repeats.
    pub scrub: Scrub,
    /// `scan` (global `re-maxage`): periodic rescan interval.
    pub rescan: Option<Duration>,
    /// `unlist`: hide matching names from listings (cosmetic; not access control).
    pub unlist: Option<Pattern>,
    /// `nohash`: index matching files by size+mtime only, never read their contents.
    pub nohash: Option<Pattern>,
    /// `hist`: where the volume's index and thumbnails live (default `<volume>/.hist`).
    pub hist: Option<PathBuf>,
    pub containment: Containment,
    /// `df`: refuse uploads that would leave less than this many bytes free.
    pub min_free: Option<u64>,
    /// `dotsrch`: search results include dotfiles (for identities with `.`). Off by default,
    /// as upstream.
    pub dot_search: bool,
    /// `keep_partial` (or `-rm_partial`): when an abandoned upload expires, keep its `.PARTIAL`
    /// if it holds data, for an admin to recover. Default: deleted (upstream keeps it unless
    /// `rm_partial`; the client cannot resume it, so it only leaks disk).
    pub keep_partial: bool,
    /// `daw`: a WebDAV-style `PUT` onto an existing file replaces it (needs `d`); without it a
    /// plain PUT keeps the old file and saves the upload under a new name.
    pub dav_replace: bool,
    /// `davauth`: anonymous WebDAV requests get a 401 challenge even where anonymous may read,
    /// so clients that only send credentials when asked sign in.
    pub dav_auth: bool,
    pub thumbs: ThumbFlags,
    pub limits: UploadLimits,
    /// `no_readme`: don't embed README.md / PREADME.md into folder listings.
    pub no_readme: bool,
    /// `no_logues`: don't embed .prologue.html / .epilogue.html into folder listings.
    pub no_logues: bool,
    /// `du_who` (global `du-who`, `-nid` = `no`): who sees the volume's free space (the
    /// listing's "X free of Y" and WebDAV's quota properties).
    pub du_who: DuWho,
    /// `lifetime`: uploads are deleted this long after they finished (an uploader may ask for
    /// less, never more). Files the scanner found are never touched. Needs `e2ds`: the index is
    /// what remembers when each file was uploaded (a config error otherwise).
    pub lifetime: Option<Duration>,
    /// `tail_who` (`notail` = nobody): who may follow a growing file with `?tail`.
    pub tail_who: TailWho,
    /// `zip_who` / `no_zip` / `zipmax*`: who may download folders as zip/tar, and how big.
    pub zip: ZipLimits,
    /// `chmod_f`, `chmod_d`, `uid`, `gid`: mode and owner of new uploads and folders.
    pub new_files: NewFiles,
    /// `rand` / `nrand`, `magic`: how uploads are named.
    pub naming: Naming,
}

/// Mode and owner given to what uploads create (upstream `chmod-f`, `chmod-d`, `uid`, `gid`).
/// None = leave it to the OS (umask, the server's own user).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NewFiles {
    pub file_mode: Option<u32>,
    pub dir_mode: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
}

/// How uploads are named (upstream `rand`, `nrand`, `magic`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Naming {
    /// `rand`: every upload gets a random name of `random_len` characters (its extension kept).
    pub random: bool,
    /// `nrand` (default 9).
    pub random_len: u8,
    /// `magic`: an upload without a name of its own gets an extension from its content.
    pub magic: bool,
}

impl Default for Naming {
    fn default() -> Naming {
        Naming {
            random: false,
            random_len: 9,
            magic: false,
        }
    }
}

/// Who may download a folder as zip/tar (upstream `zip_who` 0–3, default 3; `no_zip` = 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZipWho {
    Nobody,
    /// Accounts with `a` on the volume.
    Admins,
    /// Signed-in accounts with read access.
    SignedIn,
    /// Anyone with read access.
    #[default]
    Everyone,
}

/// Limits on one archive download (upstream `zipmaxn`, `zipmaxs`, `zipmaxt`, `zipmaxu`).
/// Checked before the first byte is sent, by counting what the archive would hold.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ZipLimits {
    pub who: ZipWho,
    /// At most this many files (None: no limit).
    pub max_files: Option<u64>,
    /// At most this many bytes of file contents.
    pub max_bytes: Option<u64>,
    /// The refusal text instead of the default one.
    pub message: Option<String>,
    /// `zipmaxu`: signed-in accounts are not limited by `max_files`/`max_bytes`.
    pub signed_in_exempt: bool,
}

/// Who may stream a growing file with `?tail` (upstream `tail_who` 0–3, default 2). Every level
/// also needs read access to the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TailWho {
    /// 0, or `notail`
    Nobody,
    /// 1: users with `a` on the volume.
    Admins,
    /// 2: any signed-in user.
    #[default]
    SignedIn,
    /// 3: anyone, anonymous included.
    Everyone,
}

impl TailWho {
    pub fn parse(v: &str) -> Result<TailWho, String> {
        Ok(match v.trim() {
            "0" => TailWho::Nobody,
            "1" => TailWho::Admins,
            "2" => TailWho::SignedIn,
            "3" => TailWho::Everyone,
            v => {
                return Err(format!(
                    "{v:?}: expected 0 (nobody), 1 (admins), 2 (signed in) or 3 (everyone)"
                ));
            }
        })
    }
}

/// Who may see a volume's free disk space (upstream `du_who`; default `all`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DuWho {
    /// `no`
    Nobody,
    /// `a`: users with `a` on the volume.
    Admins,
    /// `rw`: users who may both read and write.
    ReadWrite,
    /// `w`: users who may write.
    Write,
    /// `auth`: any signed-in user.
    Auth,
    /// `all`
    #[default]
    All,
}

impl DuWho {
    pub fn parse(v: &str) -> Result<DuWho, String> {
        Ok(match v.trim() {
            "no" => DuWho::Nobody,
            "a" => DuWho::Admins,
            "rw" => DuWho::ReadWrite,
            "w" => DuWho::Write,
            "auth" => DuWho::Auth,
            "all" => DuWho::All,
            v => return Err(format!("{v:?}: expected no, a, rw, w, auth or all")),
        })
    }

    /// Whether a viewer with these rights sees it (`signed_in`: not the anonymous user).
    pub fn allows(self, read: bool, write: bool, admin: bool, signed_in: bool) -> bool {
        match self {
            DuWho::Nobody => false,
            DuWho::Admins => admin,
            DuWho::ReadWrite => read && write,
            DuWho::Write => write,
            DuWho::Auth => signed_in,
            DuWho::All => true,
        }
    }
}

/// One parsed flag (or its negation, `-flag`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VolFlag {
    Index(bool),
    Tags(bool),
    /// A positive flag raises the mode to at least this; `-e2v*` turns it off.
    Verify(Verify),
    ScrubShare(Percent),
    ScrubEvery(Option<Duration>),
    Rescan(Option<Duration>),
    Unlist(Option<Pattern>),
    Nohash(Option<Pattern>),
    Hist(Option<PathBuf>),
    Containment(Containment),
    MinFree(Option<u64>),
    DotSearch(bool),
    KeepPartial(bool),
    DavReplace(bool),
    DavAuth(bool),
    Thumbs(bool),
    VideoThumbs(bool),
    ImageThumbs(bool),
    ThumbSize(u32, u32),
    ThumbQuality(u8),
    ThumbCrop(bool),
    Spectro(Spectro),
    SpectroLog(bool),
    Pregen(PregenSet),
    SizeRange(Option<SizeRange>),
    FilesPerIp(Option<Window>),
    BytesPerIp(Option<Window>),
    VolBytes(Option<u64>),
    VolFiles(Option<u64>),
    NoReadme(bool),
    NoLogues(bool),
    DuWho(DuWho),
    Lifetime(Option<Duration>),
    TailWho(TailWho),
    ZipWho(ZipWho),
    ZipMaxFiles(Option<u64>),
    ZipMaxBytes(Option<u64>),
    ZipMessage(Option<String>),
    ZipSignedInExempt(bool),
    FileMode(Option<u32>),
    DirMode(Option<u32>),
    Uid(Option<u32>),
    Gid(Option<u32>),
    RandomNames(bool),
    RandomLen(u8),
    Magic(bool),
}

impl VolFlags {
    pub fn apply(&mut self, f: &VolFlag) {
        match f.clone() {
            VolFlag::Index(b) => self.index = b,
            VolFlag::Tags(b) => self.tags = b,
            VolFlag::Verify(Verify::Off) => self.verify = Verify::Off,
            VolFlag::Verify(v) => self.verify = self.verify.max(v),
            // a scrub setting means verifying: report-only unless e2vu/e2vp say more
            VolFlag::ScrubShare(p) => {
                self.scrub.share = p;
                self.verify = self.verify.max(Verify::Report);
            }
            VolFlag::ScrubEvery(d) => {
                self.scrub.every = d;
                if d.is_some() {
                    self.verify = self.verify.max(Verify::Report);
                }
            }
            VolFlag::Rescan(d) => self.rescan = d,
            VolFlag::Unlist(p) => self.unlist = p,
            VolFlag::Nohash(p) => self.nohash = p,
            VolFlag::Hist(p) => self.hist = p,
            VolFlag::Containment(c) => self.containment = c,
            VolFlag::MinFree(n) => self.min_free = n,
            VolFlag::DotSearch(b) => self.dot_search = b,
            VolFlag::KeepPartial(b) => self.keep_partial = b,
            VolFlag::DavReplace(b) => self.dav_replace = b,
            VolFlag::DavAuth(b) => self.dav_auth = b,
            VolFlag::Thumbs(b) => self.thumbs.enabled = b,
            VolFlag::VideoThumbs(b) => self.thumbs.video = b,
            VolFlag::ImageThumbs(b) => self.thumbs.images = b,
            VolFlag::ThumbSize(w, h) => self.thumbs.size = (w, h),
            VolFlag::ThumbQuality(q) => self.thumbs.quality = q,
            VolFlag::ThumbCrop(b) => self.thumbs.crop = b,
            VolFlag::Spectro(p) => self.thumbs.spectro = p,
            VolFlag::SpectroLog(b) => self.thumbs.spectro_log = b,
            VolFlag::Pregen(p) => self.thumbs.pregen = p,
            VolFlag::SizeRange(r) => self.limits.size = r,
            VolFlag::FilesPerIp(w) => self.limits.files_per_ip = w,
            VolFlag::BytesPerIp(w) => self.limits.bytes_per_ip = w,
            VolFlag::VolBytes(n) => self.limits.vol_bytes = n,
            VolFlag::VolFiles(n) => self.limits.vol_files = n,
            VolFlag::NoReadme(b) => self.no_readme = b,
            VolFlag::NoLogues(b) => self.no_logues = b,
            VolFlag::DuWho(w) => self.du_who = w,
            VolFlag::Lifetime(d) => self.lifetime = d,
            VolFlag::TailWho(w) => self.tail_who = w,
            VolFlag::ZipWho(w) => self.zip.who = w,
            VolFlag::ZipMaxFiles(n) => self.zip.max_files = n,
            VolFlag::ZipMaxBytes(n) => self.zip.max_bytes = n,
            VolFlag::ZipMessage(t) => self.zip.message = t,
            VolFlag::ZipSignedInExempt(b) => self.zip.signed_in_exempt = b,
            VolFlag::FileMode(m) => self.new_files.file_mode = m,
            VolFlag::DirMode(m) => self.new_files.dir_mode = m,
            VolFlag::Uid(n) => self.new_files.uid = n,
            VolFlag::Gid(n) => self.new_files.gid = n,
            VolFlag::RandomNames(b) => self.naming.random = b,
            VolFlag::RandomLen(n) => self.naming.random_len = n,
            VolFlag::Magic(b) => self.naming.magic = b,
        }
    }
}

/// Parse `key` / `key: value` / `-key`. `Ok(None)` = not a volflag (the caller decides whether
/// that is a warning or another kind of option). Keys arrive normalised (`snake_case`).
pub fn parse(key: &str, value: Option<&str>) -> Result<Option<VolFlag>, String> {
    let (neg, key) = match key.strip_prefix('-') {
        Some(k) => (true, k),
        None => (false, key),
    };
    let on = !neg;
    let need = || value.ok_or_else(|| "needs a value".to_owned());
    let flag = match key {
        "e2ds" | "e2dsa" | "e2d" => VolFlag::Index(on),
        "e2ts" | "e2t" => VolFlag::Tags(on),
        "e2v" | "e2vu" | "e2vp" if neg => VolFlag::Verify(Verify::Off),
        "e2v" => VolFlag::Verify(Verify::Report),
        "scrub" => VolFlag::ScrubShare(if neg {
            Percent::ALL
        } else {
            Percent::parse(need()?)?
        }),
        "scrub_every" => VolFlag::ScrubEvery(if neg { None } else { duration(need()?)? }),
        "e2vu" => VolFlag::Verify(Verify::Update),
        "e2vp" => VolFlag::Verify(Verify::Quit),
        "scan" | "re_maxage" => VolFlag::Rescan(if neg { None } else { secs(need()?)? }),
        "unlist" => VolFlag::Unlist(if neg { None } else { Some(regex(need()?)?) }),
        "nohash" => VolFlag::Nohash(if neg { None } else { Some(regex(need()?)?) }),
        "hist" => VolFlag::Hist(if neg { None } else { Some(abs_path(need()?)?) }),
        "follow_symlinks" => VolFlag::Containment(if neg {
            Containment::Beneath
        } else {
            Containment::FollowSymlinks
        }),
        "dotsrch" => VolFlag::DotSearch(on),
        "nodotsrch" => VolFlag::DotSearch(false),
        "rm_partial" => VolFlag::KeepPartial(neg),
        "keep_partial" => VolFlag::KeepPartial(on),
        "daw" => VolFlag::DavReplace(on),
        "davauth" => VolFlag::DavAuth(on),
        "no_readme" => VolFlag::NoReadme(on),
        "no_logues" => VolFlag::NoLogues(on),
        "du_who" => VolFlag::DuWho(if neg {
            DuWho::Nobody
        } else {
            DuWho::parse(need()?)?
        }),
        "nid" => VolFlag::DuWho(if neg { DuWho::All } else { DuWho::Nobody }),
        // `dthumb` = thumbnails off; the global spellings are `no-thumb` etc.
        "dthumb" | "no_thumb" => VolFlag::Thumbs(neg),
        "dvthumb" | "no_vthumb" => VolFlag::VideoThumbs(neg),
        "dithumb" => VolFlag::ImageThumbs(neg),
        "thsize" | "th_size" => {
            let (w, h) = thumb_size(need()?)?;
            VolFlag::ThumbSize(w, h)
        }
        "th_qv" => VolFlag::ThumbQuality(quality(need()?)?),
        // upstream: y / n / fy / fn (the f = the client may not override; ours never does)
        "crop" | "th_crop" => VolFlag::ThumbCrop(match value.map(str::trim) {
            None => on,
            Some("y" | "fy") => on,
            Some("n" | "fn") => !on,
            Some(v) => return Err(format!("{v:?}: expected y, n, fy or fn")),
        }),
        "th_no_crop" => VolFlag::ThumbCrop(neg),
        "th_spec_p" => VolFlag::Spectro(if neg {
            Spectro::Never
        } else {
            Spectro::parse(need()?)?
        }),
        "th_spec_fl" => VolFlag::SpectroLog(on),
        "th_pregen" => VolFlag::Pregen(if neg {
            PregenSet::default()
        } else {
            PregenSet::parse(need()?)?
        }),
        "df" => VolFlag::MinFree(if neg { None } else { size_gib(need()?)? }),
        // upload limits; sizes as upstream's `unhumanize` (a bare number is bytes, unlike `df`)
        "sz" => VolFlag::SizeRange(if neg { None } else { size_range(need()?)? }),
        "maxn" => VolFlag::FilesPerIp(if neg { None } else { window(need()?)? }),
        "maxb" => VolFlag::BytesPerIp(if neg { None } else { window(need()?)? }),
        "vmaxb" => VolFlag::VolBytes(if neg { None } else { size(need()?, 0)? }),
        "no_zip" => VolFlag::ZipWho(if neg {
            ZipWho::Everyone
        } else {
            ZipWho::Nobody
        }),
        "zip_who" => VolFlag::ZipWho(match need()?.trim() {
            "0" => ZipWho::Nobody,
            "1" => ZipWho::Admins,
            "2" => ZipWho::SignedIn,
            "3" => ZipWho::Everyone,
            v => {
                return Err(format!(
                    "{v:?}: zip_who is 0 (nobody), 1 (admins), 2 (signed in) or 3 (everyone)"
                ));
            }
        }),
        // a count with an optional k/m/g suffix (binary, as upstream's unhumanize)
        "zipmaxn" => VolFlag::ZipMaxFiles(if neg { None } else { size(need()?, 0)? }),
        "zipmaxs" => VolFlag::ZipMaxBytes(if neg { None } else { size(need()?, 0)? }),
        "zipmaxt" => VolFlag::ZipMessage(if neg { None } else { Some(need()?.to_owned()) }),
        "zipmaxu" => VolFlag::ZipSignedInExempt(on),
        "chmod_f" => VolFlag::FileMode(if neg { None } else { Some(mode(need()?)?) }),
        "chmod_d" => VolFlag::DirMode(if neg { None } else { Some(mode(need()?)?) }),
        // upstream: -1 = leave alone
        "uid" => VolFlag::Uid(if neg { None } else { id(need()?)? }),
        "gid" => VolFlag::Gid(if neg { None } else { id(need()?)? }),
        "rand" => VolFlag::RandomNames(on),
        "nrand" => VolFlag::RandomLen(match need()?.trim().parse::<u8>() {
            Ok(n @ 4..=64) => n,
            _ => return Err("nrand is a name length of 4 to 64 characters".into()),
        }),
        "magic" => VolFlag::Magic(on),
        "vmaxn" => VolFlag::VolFiles(if neg { None } else { size(need()?, 0)? }),
        "lifetime" => VolFlag::Lifetime(if neg { None } else { secs(need()?)? }),
        "tail_who" => VolFlag::TailWho(if neg {
            TailWho::Nobody
        } else {
            TailWho::parse(need()?)?
        }),
        "notail" | "no_tail" => VolFlag::TailWho(if neg {
            TailWho::SignedIn
        } else {
            TailWho::Nobody
        }),
        _ => return Ok(None),
    };
    Ok(Some(flag))
}

/// `WxH`, each 16–4096.
fn thumb_size(v: &str) -> Result<(u32, u32), String> {
    let bad = || format!("{v:?}: expected WxH, e.g. 320x256");
    let (w, h) = v.trim().split_once('x').ok_or_else(bad)?;
    let (w, h): (u32, u32) = (w.parse().map_err(|_| bad())?, h.parse().map_err(|_| bad())?);
    if !(16..=4096).contains(&w) || !(16..=4096).contains(&h) {
        return Err(format!("{v:?}: each side must be 16..4096"));
    }
    Ok((w, h))
}

fn quality(v: &str) -> Result<u8, String> {
    match v.trim().parse::<u8>() {
        Ok(q @ 10..=90) => Ok(q),
        _ => Err(format!("{v:?}: expected a quality 10..90")),
    }
}

/// Seconds; 0 = off.
fn secs(v: &str) -> Result<Option<Duration>, String> {
    let n: u64 = v
        .trim()
        .parse()
        .map_err(|_| format!("{v:?} is not a number of seconds"))?;
    Ok((n > 0).then(|| Duration::from_secs(n)))
}

/// Unix permissions in octal (`644`, `0640`, `2750`), at most 07777.
fn mode(v: &str) -> Result<u32, String> {
    u32::from_str_radix(v.trim(), 8)
        .ok()
        .filter(|m| *m <= 0o7777)
        .ok_or_else(|| format!("{v:?} is not an octal mode like 644 or 2750"))
}

/// A user or group id; -1 (upstream's "do not change") = None.
fn id(v: &str) -> Result<Option<u32>, String> {
    match v.trim() {
        "-1" => Ok(None),
        n => n
            .parse()
            .map(Some)
            .map_err(|_| format!("{v:?} is not a numeric id (or -1)")),
    }
}

/// Seconds, or a number with a unit: `90`, `45m`, `12h`, `7d`, `2w`. Zero = off.
fn duration(v: &str) -> Result<Option<Duration>, String> {
    let v = v.trim();
    let (num, unit) = v.split_at(v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len()));
    let n: u64 = num
        .parse()
        .map_err(|_| format!("{v:?} is not a duration (e.g. 3600, 45m, 12h, 7d)"))?;
    let mul = match unit.trim() {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        "w" => 7 * 86_400,
        u => return Err(format!("{v:?}: unknown unit {u:?} (s, m, h, d, w)")),
    };
    Ok((n > 0).then(|| Duration::from_secs(n.saturating_mul(mul))))
}

fn regex(v: &str) -> Result<Pattern, String> {
    regex::Regex::new(v).map(Pattern).map_err(|e| e.to_string())
}

fn abs_path(v: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(v);
    if p.is_absolute() {
        Ok(p)
    } else {
        Err(format!("{v:?} must be an absolute path"))
    }
}

/// A size in GiB unless suffixed (`k`/`m`/`g`/`t`, binary); 0 = off.
pub(crate) fn size_gib(v: &str) -> Result<Option<u64>, String> {
    size(v, 30)
}

/// A size: a number times 2^`bare_shift`, or suffixed `b`/`k`/`m`/`g`/`t`/`p` (binary, any
/// case; fractions allowed, `1.5g`). 0 = off. Upstream's `unhumanize` with `bare_shift` 0.
fn size(v: &str, bare_shift: u32) -> Result<Option<u64>, String> {
    let v = v.trim();
    let bad = || format!("{v:?} is not a size like 16, 512m or 2t");
    let (num, shift) = match v.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => {
            let shift = match c.to_ascii_lowercase() {
                'b' => 0,
                'k' => 10,
                'm' => 20,
                'g' => 30,
                't' => 40,
                'p' => 50,
                _ => return Err(bad()),
            };
            (&v[..i], shift)
        }
        _ => (v, bare_shift),
    };
    // integers exactly (a byte count above 2^53 must not round), fractions through f64
    let bytes = match num.parse::<u64>() {
        Ok(n) => n
            .checked_shl(shift)
            .filter(|b| b >> shift == n)
            .ok_or_else(bad)?,
        Err(_) => {
            let n: f64 = num.parse().map_err(|_| bad())?;
            let b = n * (1u64 << shift) as f64;
            if !b.is_finite() || b < 0.0 || b >= u64::MAX as f64 {
                return Err(bad());
            }
            b as u64
        }
    };
    Ok((bytes > 0).then_some(bytes))
}

/// `sz: min-max` (upstream: `1k-3m`; a max of 0 = no upper bound). Both 0 = off.
fn size_range(v: &str) -> Result<Option<SizeRange>, String> {
    let (lo, hi) = v
        .split_once('-')
        .ok_or_else(|| format!("{v:?}: expected min-max, e.g. 1k-3m"))?;
    let min = size(lo, 0)?.unwrap_or(0);
    let max = size(hi, 0)?;
    if max.is_some_and(|m| m < min) {
        return Err(format!("{v:?}: the minimum is above the maximum"));
    }
    Ok((min > 0 || max.is_some()).then_some(SizeRange { min, max }))
}

/// `maxn: N,secs` / `maxb: SIZE,secs`. A zero count = off.
fn window(v: &str) -> Result<Option<Window>, String> {
    let (n, secs) = v
        .split_once(',')
        .ok_or_else(|| format!("{v:?}: expected max,seconds, e.g. 250,600"))?;
    let secs: u64 = secs
        .trim()
        .parse()
        .ok()
        .filter(|&s| s > 0)
        .ok_or_else(|| format!("{v:?}: the window must be a positive number of seconds"))?;
    Ok(size(n, 0)?.map(|max| Window {
        max,
        span: Duration::from_secs(secs),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negation_and_values() {
        assert_eq!(parse("e2ds", None).unwrap(), Some(VolFlag::Index(true)));
        let mut f = VolFlags::default();
        for (k, v) in [
            ("zipmaxn", Some("9k")),
            ("zipmaxs", Some("4g")),
            ("zip_who", Some("2")),
            ("zipmaxu", None),
        ] {
            f.apply(&parse(k, v).unwrap().unwrap());
        }
        assert_eq!(
            f.zip,
            ZipLimits {
                who: ZipWho::SignedIn,
                max_files: Some(9 << 10),
                max_bytes: Some(4 << 30),
                message: None,
                signed_in_exempt: true
            }
        );
        f.apply(&parse("no_zip", None).unwrap().unwrap());
        assert_eq!(f.zip.who, ZipWho::Nobody);
        assert!(parse("zip_who", Some("4")).is_err());
        let mut f = VolFlags::default();
        for (k, v) in [
            ("chmod_f", Some("640")),
            ("chmod_d", Some("2750")),
            ("uid", Some("1000")),
            ("gid", Some("-1")),
            ("rand", None),
            ("nrand", Some("12")),
            ("magic", None),
        ] {
            f.apply(&parse(k, v).unwrap().unwrap());
        }
        assert_eq!(
            f.new_files,
            NewFiles {
                file_mode: Some(0o640),
                dir_mode: Some(0o2750),
                uid: Some(1000),
                gid: None
            }
        );
        assert_eq!(
            f.naming,
            Naming {
                random: true,
                random_len: 12,
                magic: true
            }
        );
        assert!(parse("chmod_f", Some("999")).is_err(), "not octal");
        assert!(parse("chmod_f", Some("17777")).is_err(), "beyond 07777");
        assert!(parse("nrand", Some("2")).is_err());
        // e2v modes: the strongest wins, a negation turns verifying off
        let mut f = VolFlags::default();
        for k in ["e2vu", "e2v"] {
            f.apply(&parse(k, None).unwrap().unwrap());
        }
        assert_eq!(f.verify, Verify::Update);
        f.apply(&parse("e2vp", None).unwrap().unwrap());
        assert_eq!(f.verify, Verify::Quit);
        f.apply(&parse("-e2v", None).unwrap().unwrap());
        assert_eq!(f.verify, Verify::Off);
        // scrub: a share and a period; either one alone turns verifying on (report)
        let mut f = VolFlags::default();
        f.apply(&parse("scrub", Some("8%")).unwrap().unwrap());
        f.apply(&parse("scrub_every", Some("7d")).unwrap().unwrap());
        assert_eq!(f.verify, Verify::Report);
        assert_eq!(f.scrub.share.get(), 8);
        assert_eq!(f.scrub.every, Some(Duration::from_secs(7 * 86_400)));
        assert!(
            parse("scrub", Some("0")).is_err(),
            "0 % would check nothing"
        );
        assert!(parse("scrub", Some("101")).is_err());
        assert!(parse("scrub_every", Some("3x")).is_err());
        assert_eq!(parse("-e2ds", None).unwrap(), Some(VolFlag::Index(false)));
        assert_eq!(
            parse("scan", Some("60")).unwrap(),
            Some(VolFlag::Rescan(Some(Duration::from_secs(60))))
        );
        assert_eq!(
            parse("scan", Some("0")).unwrap(),
            Some(VolFlag::Rescan(None))
        );
        assert!(parse("scan", None).is_err());
        assert!(parse("unlist", Some("(")).is_err());
        assert_eq!(parse("nonsense", None).unwrap(), None);
    }

    #[test]
    fn sizes() {
        assert_eq!(size_gib("16").unwrap(), Some(16 << 30));
        assert_eq!(size_gib("512m").unwrap(), Some(512 << 20));
        assert_eq!(size_gib("0").unwrap(), None);
        assert!(size_gib("12x").is_err());
        assert!(size_gib("-1").is_err());
        // unhumanize: bare = bytes; exact integers; overflow refused
        assert_eq!(size("4k", 0).unwrap(), Some(4096));
        assert_eq!(size("1.5K", 0).unwrap(), Some(1536));
        assert_eq!(size("100b", 0).unwrap(), Some(100));
        assert_eq!(size("9007199254740993", 0).unwrap(), Some(9007199254740993));
        assert!(size("16777216t", 0).is_err());
        assert!(size("1e30", 0).is_err());
    }

    #[test]
    fn upload_limits() {
        assert_eq!(
            parse("sz", Some("1k-3m")).unwrap(),
            Some(VolFlag::SizeRange(Some(SizeRange {
                min: 1024,
                max: Some(3 << 20)
            })))
        );
        assert_eq!(
            parse("sz", Some("1k-0")).unwrap(),
            Some(VolFlag::SizeRange(Some(SizeRange {
                min: 1024,
                max: None
            })))
        );
        assert_eq!(
            parse("sz", Some("0-0")).unwrap(),
            Some(VolFlag::SizeRange(None))
        );
        assert!(parse("sz", Some("3m-1k")).is_err());
        assert!(parse("sz", Some("1k")).is_err());
        assert_eq!(
            parse("maxn", Some("250,600")).unwrap(),
            Some(VolFlag::FilesPerIp(Some(Window {
                max: 250,
                span: Duration::from_secs(600)
            })))
        );
        assert_eq!(
            parse("maxb", Some("1g,300")).unwrap(),
            Some(VolFlag::BytesPerIp(Some(Window {
                max: 1 << 30,
                span: Duration::from_secs(300)
            })))
        );
        assert!(parse("maxb", Some("1g,0")).is_err());
        assert!(parse("maxn", Some("250")).is_err());
        assert_eq!(
            parse("vmaxb", Some("1g")).unwrap(),
            Some(VolFlag::VolBytes(Some(1 << 30)))
        );
        assert_eq!(
            parse("vmaxn", Some("4k")).unwrap(),
            Some(VolFlag::VolFiles(Some(4096)))
        );
        assert_eq!(
            parse("-vmaxn", None).unwrap(),
            Some(VolFlag::VolFiles(None))
        );
    }
}

#[cfg(test)]
mod pregen_tests {
    use super::PregenSet;

    #[test]
    fn pregen_specs_round_trip() {
        let p = PregenSet::parse("w, wf3,x,j,w").unwrap();
        assert_eq!(p.specs().collect::<Vec<_>>(), ["j", "w", "wf3", "x"]);
        assert!(PregenSet::parse("").unwrap().is_empty());
        for bad in ["q", "w3f", "wff", "opus"] {
            assert!(PregenSet::parse(bad).is_err(), "{bad}");
        }
    }
}

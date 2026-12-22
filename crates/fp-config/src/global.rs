//! `[global]` options, typed.
//!
//! Every key is matched exhaustively in [`Global::set`]: a typed field, a volflag default, a
//! known-but-not-implemented upstream option (warning with the reason), or unknown (warning).

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use ipnet::IpNet;

use crate::error::WarningKind;
use crate::types::{UserName, VPath};
use crate::volflags::{self, VolFlag};

/// Which peers may set the client-IP header and the IdP user/group headers (`xff-src`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustedProxies {
    /// Explicit CIDRs (the default is loopback only).
    Nets(Vec<IpNet>),
    /// `lan`: loopback, RFC 1918, link-local, ULA.
    Lan,
    /// `any`: every peer (only sane behind a proxy that strips the headers, e.g. a CDN).
    Any,
}

impl TrustedProxies {
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = canonical_ip(ip);
        match self {
            TrustedProxies::Any => true,
            TrustedProxies::Nets(n) => n.iter().any(|n| n.contains(&ip)),
            TrustedProxies::Lan => match ip {
                IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
                IpAddr::V6(v6) => {
                    v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
                }
            },
        }
    }

    fn parse(v: &str) -> Result<Self, String> {
        match v.trim() {
            "any" => return Ok(TrustedProxies::Any),
            "lan" | "local" | "private" | "prvt" => return Ok(TrustedProxies::Lan),
            _ => {}
        }
        v.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.parse::<IpNet>()
                    .or_else(|_| s.parse::<IpAddr>().map(IpNet::from))
                    .map_err(|_| format!("{s:?} is not a CIDR"))
            })
            .collect::<Result<_, _>>()
            .map(TrustedProxies::Nets)
    }
}

/// `::ffff:1.2.3.4` and `1.2.3.4` are the same client.
pub fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

/// `ban-pw: N,W,B` — more than N wrong passwords within W minutes bans the client for B minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BanPolicy {
    pub max_failures: u32,
    pub window: Duration,
    pub ban: Duration,
}

impl BanPolicy {
    fn parse(v: &str) -> Result<Option<Self>, String> {
        if v.trim() == "no" {
            return Ok(None);
        }
        let n: Vec<u64> = v
            .split(',')
            .map(|s| s.trim().parse::<u64>())
            .collect::<Result<_, _>>()
            .map_err(|_| "expected N,W,B or no".to_owned())?;
        let [max, w, b] = n[..] else {
            return Err("expected N,W,B or no".into());
        };
        Ok(Some(BanPolicy {
            max_failures: u32::try_from(max).map_err(|_| "N too large")?,
            window: Duration::from_secs(w * 60),
            ban: Duration::from_secs(b * 60),
        }))
    }
}

/// `N,W`: at most N failures within W minutes (fileparty's share-password limits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailLimit {
    pub max_failures: u32,
    pub window: Duration,
}

impl FailLimit {
    /// `N,W` (minutes), or `no` / `0` = no limit.
    fn parse(v: &str) -> Result<Option<Self>, String> {
        let v = v.trim();
        if v == "no" || v == "0" {
            return Ok(None);
        }
        let bad = || "expected N,W (failures, minutes) or no".to_owned();
        let (n, w) = v.split_once(',').ok_or_else(bad)?;
        let n: u32 = n.trim().parse().map_err(|_| bad())?;
        let w: u64 = w.trim().parse().map_err(|_| bad())?;
        if n == 0 || w == 0 {
            return Ok(None);
        }
        Ok(Some(FailLimit {
            max_failures: n,
            window: Duration::from_secs(w * 60),
        }))
    }
}

/// Share hardening; fileparty's own options (upstream has none of these). Why and the numbers:
/// docs/SECURITY.md.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareRules {
    /// `shr-pw-ip: N,W`: N wrong share passwords from one client within W minutes and it gets
    /// 429 until the window ends, before any password is checked. Default 5,10.
    pub pw_per_ip: Option<FailLimit>,
    /// `shr-pw-key: N,W`: the same per share, from all clients together (a distributed guess).
    /// Default 20,10.
    pub pw_per_key: Option<FailLimit>,
    /// `shr-kmin`: the shortest share key a client may choose (random keys are 16). Default 12.
    pub key_min_len: usize,
    /// `shr-exp-max` (minutes): the longest a new or extended share may live; a request for
    /// longer, or for "never", gets this. `None` (the default) = no limit, as upstream.
    pub max_lifetime: Option<Duration>,
    /// `shr-unlock` (hours): how long a visitor who gave a share's password stays unlocked in
    /// that browser (the unlock cookie; never past the share's own expiry). Default 7 days.
    pub unlock_ttl: Duration,
}

/// The longest share key (`fp_vfs::ShareKey::MAX_LEN`; config cannot depend on the VFS).
pub const SHARE_KEY_MAX_LEN: usize = 64;

impl Default for ShareRules {
    fn default() -> Self {
        ShareRules {
            pw_per_ip: Some(FailLimit {
                max_failures: 5,
                window: Duration::from_secs(600),
            }),
            pw_per_key: Some(FailLimit {
                max_failures: 20,
                window: Duration::from_secs(600),
            }),
            key_min_len: 12,
            max_lifetime: None,
            unlock_ttl: Duration::from_secs(7 * 86_400),
        }
    }
}

/// Bans for behaviour other than wrong passwords, as upstream (all on by default there).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Strikes {
    /// `ban-pwc`: password changes (default 5 in 60 min → 1 day).
    pub pwc: Option<BanPolicy>,
    /// `ban-404`: 404s, counted only for clients that may GET but not list (default 50,60,1440).
    pub e404: Option<BanPolicy>,
    /// `ban-403` (default 9,2,1440).
    pub e403: Option<BanPolicy>,
    /// `ban-422`: invalid requests (default 9,2,1440).
    pub e422: Option<BanPolicy>,
    /// `ban-url`: 403/404/422 on a `sus-urls` path (default 9,2,1440).
    pub url: Option<BanPolicy>,
    /// `sus-urls` (default `\.php$|(^|/)wp-(admin|content|includes)/`); `None` = `no`.
    pub sus_urls: Option<volflags::Pattern>,
    /// `nonsus-urls`: never counted for 403/404 (favicon, robots.txt, `.well-known`, …).
    pub nonsus_urls: Option<volflags::Pattern>,
    pub dont_ban: DontBan,
}

/// `dont-ban`: clients at this access level or above are never banned by [`Strikes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DontBan {
    /// `no` (default)
    #[default]
    Nobody,
    /// `any`
    Anyone,
    /// `auth`: signed-in accounts
    SignedIn,
    /// `aa`: administers some volume
    AdminAnywhere,
    /// `av`: administers the volume of the request
    AdminHere,
    /// `rw`: may read and write here
    ReadWriteHere,
}

impl DontBan {
    fn parse(v: &str) -> Result<DontBan, String> {
        Ok(match v.trim() {
            "no" => DontBan::Nobody,
            "any" => DontBan::Anyone,
            "auth" => DontBan::SignedIn,
            "aa" => DontBan::AdminAnywhere,
            "av" => DontBan::AdminHere,
            "rw" => DontBan::ReadWriteHere,
            _ => return Err("expected no, any, auth, aa, av or rw".into()),
        })
    }
}

fn pattern(v: &str) -> Result<Option<volflags::Pattern>, String> {
    let v = v.trim();
    if v.is_empty() || v == "no" {
        return Ok(None);
    }
    regex::Regex::new(v)
        .map(|r| Some(volflags::Pattern(r)))
        .map_err(|e| format!("bad regex: {e}"))
}

impl Default for Strikes {
    fn default() -> Strikes {
        let p = |n, w: u64, b: u64| {
            Some(BanPolicy {
                max_failures: n,
                window: Duration::from_secs(w * 60),
                ban: Duration::from_secs(b * 60),
            })
        };
        Strikes {
            pwc: p(5, 60, 1440),
            e404: p(50, 60, 1440),
            e403: p(9, 2, 1440),
            e422: p(9, 2, 1440),
            url: p(9, 2, 1440),
            sus_urls: pattern(r"\.php$|(^|/)wp-(admin|content|includes)/").unwrap(),
            nonsus_urls: pattern(r"^(favicon\..{3}|robots\.txt)$|^apple-touch-icon|^\.well-known")
                .unwrap(),
            dont_ban: DontBan::Nobody,
        }
    }
}

/// `ah-alg`: only matters for verifying upstream's static-salt `+…` hashes. Our own hashes are
/// always argon2id PHC strings with a per-hash salt (docs/SECURITY.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyHashAlg {
    None,
    /// upstream defaults: t=3, m=256 MiB, p=4, v=0x13.
    Argon2 {
        t: u32,
        m_mib: u32,
        p: u32,
        version: u32,
    },
    /// Not supported: configs using these must re-hash (startup error if a `+` hash appears).
    Scrypt,
    Sha2,
}

impl LegacyHashAlg {
    fn parse(v: &str) -> Result<Self, String> {
        let mut it = v.split(',').map(str::trim);
        let num =
            |s: Option<&str>, d: u32| s.map_or(Ok(d), |s| s.parse().map_err(|_| format!("{s:?}")));
        Ok(match it.next().unwrap_or("") {
            "none" | "" => LegacyHashAlg::None,
            "argon2" => LegacyHashAlg::Argon2 {
                t: num(it.next(), 3)?,
                m_mib: num(it.next(), 256)?,
                p: num(it.next(), 4)?,
                version: num(it.next(), 19)?,
            },
            "scrypt" => LegacyHashAlg::Scrypt,
            "sha2" => LegacyHashAlg::Sha2,
            o => return Err(format!("unknown algorithm {o:?}")),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Idp {
    /// Headers carrying the user name, tried in order (`idp-h-usr`, repeatable).
    pub user_headers: Vec<String>,
    pub group_header: Option<String>,
    /// Characters separating groups in the groups header (`idp-gsep`).
    pub group_separators: String,
    /// The IdP's current users (`idp-users`, JSON): a token works only while its owner is
    /// listed and enabled, with the IdP groups listed there (fp-auth `idp_users`).
    pub users_file: Option<std::path::PathBuf>,
}

impl Default for Idp {
    fn default() -> Self {
        Idp {
            user_headers: Vec::new(),
            group_header: None,
            group_separators: "|:;+,".into(),
            users_file: None,
        }
    }
}

/// The Downloads page (docs/DOWNLOADS.md): the server fetches links, torrents go to qBittorrent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetch {
    /// `fetch`
    pub enabled: bool,
    /// `fetch-accs`: accounts that may use it besides admins; `*` = everyone signed in.
    pub accounts: Vec<String>,
    /// `fetch-dir`: the folder the page suggests.
    pub dir: Option<VPath>,
    /// `fetch-max`: downloads at the same time.
    pub at_once: usize,
    /// `fetch-maxsize`: largest file, in bytes.
    pub max_size: Option<u64>,
    /// `fetch-lan`: `yes` = any address, or a list of networks allowed besides the internet.
    pub lan: FetchLan,
    /// `fetch-qbt`: qBittorrent's address.
    pub qbt_url: Option<String>,
    pub qbt_user: Option<String>,
    /// `fetch-qbt-pw`: the password, or with no user an API key; `file:/path` reads it.
    pub qbt_password: Option<crate::Secret>,
    /// `fetch-qbt-map: FOLDER=PATH`: a folder here and the same one inside qBittorrent.
    pub qbt_folders: Vec<(VPath, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchLan {
    Nets(Vec<IpNet>),
    Any,
}

impl Default for Fetch {
    fn default() -> Fetch {
        Fetch {
            enabled: false,
            accounts: Vec::new(),
            dir: None,
            at_once: 3,
            max_size: None,
            lan: FetchLan::Nets(Vec::new()),
            qbt_url: None,
            qbt_user: None,
            qbt_password: None,
            qbt_folders: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wopi {
    pub enabled: bool,
    /// The editor's public URL (`wopi-url`).
    pub client_url: Option<String>,
    /// The URL the editor uses to reach us (`wopi-api`).
    pub api_url: Option<String>,
    /// `wopi-urls H=U`: another editor URL for requests to host `H` (lowercase).
    pub client_urls: Vec<(String, String)>,
    /// `wopi-accs`: only these accounts may open the editor; empty = everyone with access.
    pub accounts: Vec<String>,
    /// How the editor's TLS certificate is checked when we fetch its discovery.
    pub crt: WopiCrt,
    /// `wopi-ttl`: how long an editor session (its access token) lives.
    pub ttl: Duration,
    /// `wopi-wdel`: saving needs delete permission too (default: read + write).
    pub write_needs_delete: bool,
    /// `wopi-salt`: file-id salt; `None` = a random one kept in the WOPI database.
    pub salt: Option<String>,
    /// `wopi-gate`: the editor sits behind a reverse proxy that asks us (`/.cpr/wopi-gate`)
    /// before serving it; launches go through its gate entry and carry a gate key.
    pub gate: bool,
}

/// `wopi-crt`: the editor's certificate check.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WopiCrt {
    /// The usual public CAs (Mozilla's roots, built in).
    #[default]
    System,
    /// Trust this CA / certificate file (self-signed editors).
    CaFile(PathBuf),
    /// `wopi-crt: no`: no check at all (warned about at startup).
    Insecure,
}

impl Wopi {
    /// The editor URL for a request to `host` (`wopi-urls`, else `wopi-url`).
    pub fn client_url_for(&self, host: &str) -> Option<&str> {
        let host = host.to_ascii_lowercase();
        self.client_urls
            .iter()
            .find(|(h, _)| *h == host)
            .map(|(_, u)| u.as_str())
            .or(self.client_url.as_deref())
    }

    /// May this account open the editor (`wopi-accs`)? Anonymous is `*`.
    pub fn allows(&self, acct: &str) -> bool {
        self.accounts.is_empty() || self.accounts.iter().any(|a| a == acct)
    }
}

/// Server-wide thumbnail settings (per-volume ones are [`crate::volflags::ThumbFlags`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbs {
    /// `th-mt`: worker threads; 0 = half the cores, at most 4.
    pub workers: usize,
    /// `th-maxage`: drop cached thumbnails nobody asked for in this long (`None` = keep).
    pub max_age: Option<Duration>,
    /// `th-clean`: how often to look (`None` = never).
    pub clean: Option<Duration>,
    /// `th-covers`: a folder's picture, first match wins (any case, also as a dotfile).
    pub covers: Vec<String>,
    /// `th-no-jxl`: no JPEG XL thumbnails (`?th=x`) even when ffmpeg can write them.
    pub no_jxl: bool,
    /// `th-pre-rl`: while thumbnails are made ahead of time, a progress line this often.
    pub pregen_log: Duration,
}

impl Default for Thumbs {
    fn default() -> Self {
        Thumbs {
            workers: 0,
            max_age: Some(Duration::from_secs(7 * 86_400)),
            clean: Some(Duration::from_secs(43_200)),
            covers: ["folder.png", "folder.jpg", "cover.png", "cover.jpg"]
                .map(str::to_owned)
                .into(),
            no_jxl: false,
            pregen_log: Duration::from_secs(30),
        }
    }
}

/// Audio transcoding for the players (`?th=opus|owa|caf|mp3|flac|wav`; upstream's
/// "transcoding options").
#[derive(Debug, Clone, PartialEq)]
pub struct Acode {
    /// `no-acode` turns it off.
    pub enabled: bool,
    /// `q-opus`: kbit/s for opus, webm-opus and caf-opus; 0 = those formats off.
    pub opus_kbps: u32,
    /// `q-mp3`: `q0`…`q9` (VBR, 0 = best) or `<n>k` (CBR); `0` = off.
    pub mp3: Mp3Quality,
    /// `allow-flac`, `allow-wav`: the lossless targets (off by default: large).
    pub flac: bool,
    pub wav: bool,
    /// `no-caf`, `no-owa`: answer those with mp3 instead.
    pub caf: bool,
    pub owa: bool,
    /// `ac-convt`: one transcode's wall-clock limit.
    pub timeout: Duration,
    /// `ac-maxage`: cached transcodes nobody asked for in this long are deleted (`None` = keep).
    pub max_age: Option<Duration>,
}

impl Default for Acode {
    fn default() -> Self {
        Acode {
            enabled: true,
            opus_kbps: 128,
            mp3: Mp3Quality::Vbr(2),
            flac: false,
            wav: false,
            caf: true,
            owa: true,
            timeout: Duration::from_secs(150),
            max_age: Some(Duration::from_secs(86_400)),
        }
    }
}

/// `q-mp3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mp3Quality {
    Off,
    /// `q0`…`q9`: LAME's VBR quality (`-q:a`).
    Vbr(u8),
    /// `<n>k`: constant bit rate (`-b:a`).
    Cbr(u32),
}

impl Mp3Quality {
    pub fn parse(v: &str) -> Result<Mp3Quality, String> {
        let v = v.trim().to_ascii_lowercase();
        let bad = || format!("{v:?}: expected q0..q9, a bit rate like 192k, or 0");
        if v == "0" || v.is_empty() {
            return Ok(Mp3Quality::Off);
        }
        if let Some(q) = v.strip_prefix('q') {
            let q: u8 = q.parse().map_err(|_| bad())?;
            return if q <= 9 {
                Ok(Mp3Quality::Vbr(q))
            } else {
                Err(bad())
            };
        }
        let k: u32 = v
            .strip_suffix('k')
            .ok_or_else(bad)?
            .parse()
            .map_err(|_| bad())?;
        if (8..=320).contains(&k) {
            Ok(Mp3Quality::Cbr(k))
        } else {
            Err(bad())
        }
    }
}

/// Terminal colours in the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogColor {
    /// Colours when stderr is a terminal and `NO_COLOR` is unset.
    #[default]
    Auto,
    /// `ansi`
    Always,
    /// `no-ansi`
    Never,
}

/// The log (docs/LOGGING.md).
#[derive(Debug, Clone, PartialEq)]
pub struct Log {
    /// `lo`: the log file's path, a strftime pattern (`log/fileparty-%Y-%m%d.log`).
    pub file: Option<String>,
    /// `q`: the terminal shows warnings and errors only.
    pub quiet: bool,
    pub color: LogColor,
    /// `log-utc`
    pub utc: bool,
    /// `lo-keep: DAYS`: finished log files are gzipped, and deleted after this long.
    pub keep: Option<Duration>,
    /// `lf-url`: requests whose path and query match are not logged (the UI's own files,
    /// thumbnails, macOS litter).
    pub skip_url: Option<volflags::Pattern>,
}

/// Upstream's `--lf-url` default.
pub const LF_URL_DEFAULT: &str = r"^/\.cpr/|[?&]th=[xwjp]|/\.(_|ql_|DS_Store$|localized$)";

impl Default for Log {
    fn default() -> Self {
        Log {
            file: None,
            quiet: false,
            color: LogColor::Auto,
            utc: false,
            keep: None,
            skip_url: Some(volflags::Pattern(
                regex::Regex::new(LF_URL_DEFAULT).expect("a valid pattern"),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Global {
    pub listen: Vec<IpAddr>,
    pub ports: Vec<u16>,
    pub name: String,
    pub trusted_proxies: TrustedProxies,
    /// Header with the client IP chain, set by a trusted proxy (`xff-hdr`).
    pub client_ip_header: String,
    pub idp: Idp,
    /// Users allowed into `?idp` (the IdP cache page).
    pub idp_admins: Vec<UserName>,
    /// Name of the implicit group of all signed-in users (`grp-all`).
    pub all_users_group: String,
    pub basic_auth: bool,
    /// A password cookie wins over a Basic header (`bauth-last`).
    pub basic_auth_last: bool,
    pub legacy_hash: LegacyHashAlg,
    /// Salt of upstream's `+…` hashes (`ah-salt`); only needed to verify those.
    pub legacy_salt: Option<String>,
    pub ban_pw: Option<BanPolicy>,
    /// The other ban triggers (`ban-pwc`, `ban-404`, `ban-403`, `ban-422`, `ban-url`, …).
    pub strikes: Strikes,
    /// Session lifetime after the last use (`logout`, hours; upstream's option, sliding).
    pub session_idle: Duration,
    /// Longest a session lives however often it is used (`logout-max`, hours; ours). Default 90
    /// days: a stolen cookie dies within a quarter (browsers would allow
    /// up to 400 days, RFC 6265bis, which is the most this may be set to and still be honoured).
    pub session_max: Duration,
    /// Where volume data (index, thumbnails) lives unless a volume says otherwise.
    pub hist: Option<PathBuf>,
    /// Virtual folder under which shares appear (`shr`).
    pub shares: Option<VPath>,
    /// Public URL prefix for share links (`shr-site`).
    pub share_site: Option<String>,
    /// The share database (`shr-db`; default `<hist>/fileparty-shares.db`).
    pub share_db: Option<PathBuf>,
    /// Users changing their own passwords (`chpw`, `chpw-db`, `chpw-len`, `chpw-no`).
    pub chpw: Chpw,
    /// `acao`: other origins (`https://host`) whose pages may send state-changing requests
    /// (upstream's default `*` only ever affected response headers: it lets no origin past the
    /// CSRF check, so `*` is ignored here).
    pub acao: Vec<String>,
    /// `s-thead`: a client has this long to send the request headers (slowloris guard).
    pub header_timeout: Duration,
    /// `s-tbody`: a connection that moves no byte in either direction for this long is closed
    /// (a stalled upload or a client that stopped reading); `None` = `0` = never.
    pub idle_timeout: Option<Duration>,
    /// `nc`: at most this many open connections (all listeners together); beyond it the server
    /// stops accepting until one closes (the kernel backlog holds the rest).
    pub max_connections: usize,
    /// Who sees and edits every share (`shr-adm`, comma-separated; upstream compared the whole
    /// option string with one user name, so only a single admin ever worked).
    pub share_admins: Vec<UserName>,
    /// Who may create shares (`shr-who`).
    pub share_who: ShareWho,
    /// An expired share stays revivable this long before it is deleted (`shr-rt`, minutes).
    pub share_revive: Duration,
    /// `shr-pw-ip`, `shr-pw-key`, `shr-kmin`, `shr-exp-max`.
    pub share_rules: ShareRules,
    /// Everyone may see upload times on `?ru` (`ups-when`).
    pub upload_times_public: bool,
    pub acode: Acode,
    /// `nih`: leave the server name out of the listing's info line (`srvinf`).
    pub hide_name: bool,
    /// How long an uploader may delete their own upload without the delete permission
    /// (`unpost`, seconds; 0 = never).
    pub unpost: Duration,
    /// Forget an unfinished upload after this long without activity (`snap-drop`, minutes).
    pub snap_drop: Duration,
    pub wopi: Wopi,
    pub fetch: Fetch,
    pub thumbs: Thumbs,
    pub log: Log,
    /// Global defaults applied to every volume before its own flags.
    pub vol_defaults: Vec<VolFlag>,
    /// Upstream UI switches that still have a server-side effect (the UI itself is the built-in app).
    pub stock: StockUi,
    /// OpenMetrics at `/.cpr/metrics` (`stats`, `stats-u`, `nos-*`).
    pub stats: Stats,
}

/// `--stats`: OpenMetrics (Prometheus) at `/.cpr/metrics` for admins of any volume and the
/// `stats-u` users (upstream's `metrics.py`). The costly groups can be left out with upstream's
/// `nos-*` switches; `nos-vst` (indexer state) and `nos-dup` (duplicate files) have no
/// counterpart here: those groups are not reported at all.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stats {
    pub on: bool,
    /// `stats-u`: accounts allowed besides admins.
    pub users: Vec<UserName>,
    /// `nos-hdd`: no disk size / free space.
    pub no_disk: bool,
    /// `nos-vol`: no files / bytes per volume (from the index).
    pub no_vol: bool,
    /// `nos-unf`: no unfinished uploads.
    pub no_unfinished: bool,
}

/// The few upstream "stock UI" switches that still have a server-side effect now that the only
/// UI is the built-in Svelte app. The purely cosmetic ones (spinner, favico, bname, doctitle,
/// lang, theme, html-head, no-robots, force-js) drove the removed server-rendered HTML pages and
/// are accepted-but-ignored by the config parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StockUi {
    /// `ver`: show the version in the control panel.
    pub show_version: bool,
    /// `k304`: close the connection after every 304 (a per-client cookie; buggy proxies).
    pub k304: Switch304,
    /// `no304`: never answer 304 (a per-client cookie; buggy browser caches).
    pub no304: Switch304,
    /// `dl-list`: who sees the control panel's active downloads (and `/?dls`).
    pub dl_list: DlList,
}

/// `chpw*`: kept apart from the switch so the keys may come in any order; fp-auth resolves
/// the store's default place (`<hist>/fileparty-chpw.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chpw {
    pub on: bool,
    pub db: Option<PathBuf>,
    pub min_len: usize,
    pub deny: Vec<UserName>,
}

impl Default for Chpw {
    fn default() -> Chpw {
        Chpw {
            on: false,
            db: None,
            min_len: 8,
            deny: Vec::new(),
        }
    }
}

/// Upstream's `--dl-list` `0|1|2`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DlList {
    /// `0`
    Nobody,
    /// `1`: accounts that administer some volume.
    Admins,
    /// `2` (default): everyone, each seeing only the paths they may read.
    #[default]
    Everyone,
}

impl DlList {
    fn parse(v: &str) -> Result<DlList, String> {
        match v.trim() {
            "0" => Ok(DlList::Nobody),
            "1" => Ok(DlList::Admins),
            "2" => Ok(DlList::Everyone),
            _ => Err("expected 0 (nobody), 1 (admins) or 2 (everyone)".into()),
        }
    }
}

/// Upstream's `--k304` / `--no304` `0|1|2`: whether the control panel offers the per-client
/// switch, and its default when the client has not chosen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Switch304 {
    /// `0`: not offered, off.
    #[default]
    Hidden,
    /// `1`: offered, off unless the client turns it on.
    Off,
    /// `2`: offered, on unless the client turns it off.
    On,
}

impl Switch304 {
    fn parse(v: &str) -> Result<Switch304, String> {
        match v.trim() {
            "0" => Ok(Switch304::Hidden),
            "1" => Ok(Switch304::Off),
            "2" => Ok(Switch304::On),
            _ => Err("expected 0 (hidden), 1 (offered, off) or 2 (offered, on)".into()),
        }
    }
    /// Whether the client's cookie (`y`/`n`, or none) turns it on.
    pub fn on(self, cookie: Option<&str>) -> bool {
        cookie == Some("y") || (self == Switch304::On && cookie != Some("n"))
    }
}

impl Default for StockUi {
    fn default() -> StockUi {
        StockUi {
            show_version: false,
            k304: Switch304::Hidden,
            no304: Switch304::Hidden,
            dl_list: DlList::Everyone,
        }
    }
}

/// `shr-who`: who may create shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareWho {
    /// `no`
    Nobody,
    /// `a`: users with `a` on the source volume.
    Admins,
    /// `auth` (default): any signed-in user (with the permissions they grant).
    Auth,
}

impl Default for Global {
    fn default() -> Self {
        Global {
            listen: vec![IpAddr::from([127, 0, 0, 1])],
            ports: vec![3923],
            name: "fileparty".into(),
            trusted_proxies: TrustedProxies::Nets(vec![
                "127.0.0.0/8".parse().expect("literal"),
                "::1/128".parse().expect("literal"),
            ]),
            client_ip_header: "x-forwarded-for".into(),
            idp: Idp::default(),
            idp_admins: Vec::new(),
            all_users_group: "acct".into(),
            basic_auth: true,
            basic_auth_last: false,
            legacy_hash: LegacyHashAlg::None,
            legacy_salt: None,
            ban_pw: Some(BanPolicy {
                max_failures: 9,
                window: Duration::from_secs(60 * 60),
                ban: Duration::from_secs(1440 * 60),
            }),
            strikes: Strikes::default(),
            session_idle: Duration::from_secs(8086 * 3600),
            session_max: Duration::from_secs(90 * 86_400),
            hist: None,
            shares: None,
            share_site: None,
            share_db: None,
            chpw: Chpw::default(),
            acao: Vec::new(),
            header_timeout: Duration::from_secs(120),
            idle_timeout: Some(Duration::from_secs(128)),
            max_connections: 1024,
            share_admins: Vec::new(),
            share_who: ShareWho::Auth,
            share_revive: Duration::from_secs(1440 * 60),
            share_rules: ShareRules::default(),
            upload_times_public: false,
            hide_name: false,
            acode: Acode::default(),
            unpost: Duration::from_secs(12 * 3600),
            snap_drop: Duration::from_secs(1440 * 60),
            fetch: Fetch::default(),
            wopi: Wopi {
                enabled: false,
                client_url: None,
                api_url: None,
                client_urls: Vec::new(),
                accounts: Vec::new(),
                crt: WopiCrt::System,
                ttl: Duration::from_secs(1800),
                write_needs_delete: false,
                salt: None,
                gate: false,
            },
            thumbs: Thumbs::default(),
            log: Log::default(),
            vol_defaults: Vec::new(),
            stock: StockUi::default(),
            stats: Stats::default(),
        }
    }
}

/// Result of one `[global]` key.
pub(crate) enum Outcome {
    Set,
    Warn(WarningKind),
}

impl Global {
    /// Whether `key` (as written, dashes or underscores) needs a value: true when setting it
    /// without one is an error. Flags and unknown keys take none. Lets the command line tell
    /// `--th-mt 4` (a value) from `-q -e2ds` (two flags) without a list of options.
    pub fn takes_value(key: &str) -> bool {
        let key = key.replace('-', "_");
        // These accept an empty value (pattern("") means "off"), so probing with None answers
        // "flag" and `--sus-urls RE` would eat RE as a stray argument.
        if matches!(key.as_str(), "sus_urls" | "nonsus_urls") {
            return true;
        }
        Global::default().set(&key, None).is_err()
    }

    /// Apply one option. `key` is normalised (no leading dashes, `snake_case`).
    pub(crate) fn set(&mut self, key: &str, value: Option<&str>) -> Result<Outcome, String> {
        let need = || {
            value
                .map(str::trim)
                .ok_or_else(|| "needs a value".to_owned())
        };
        let flag = || value.is_none();
        let s = |v: &str| (!v.is_empty()).then(|| v.to_owned());
        match key {
            "i" => {
                self.listen = csv(need()?)
                    .map(|s| s.parse().map_err(|_| format!("{s:?} is not an IP")))
                    .collect::<Result<_, _>>()?
            }
            "p" => {
                self.ports = csv(need()?)
                    .map(|s| s.parse().map_err(|_| format!("{s:?} is not a port")))
                    .collect::<Result<_, _>>()?
            }
            "name" => self.name = need()?.to_owned(),
            "xff_src" => self.trusted_proxies = TrustedProxies::parse(need()?)?,
            "xff_hdr" => self.client_ip_header = need()?.to_ascii_lowercase(),
            "rproxy" => {
                // Upstream picks "the Nth x-forwarded-for entry" (1 = the left-most, which the
                // client itself can forge). We always walk the chain from the right, skipping
                // trusted proxies, which is correct for any depth; the value only says whether
                // to look at the header at all.
                let depth: i64 = need()?.parse().map_err(|_| "not a number".to_owned())?;
                if depth == 1 {
                    return Ok(Outcome::Warn(WarningKind::Overridden {
                        key: "rproxy".into(),
                        reason: "the left-most x-forwarded-for entry is client-controlled; the client IP is the right-most untrusted hop",
                    }));
                }
            }
            "idp_h_usr" | "hdr_au_usr" => self.idp.user_headers.push(need()?.to_ascii_lowercase()),
            "idp_users" => self.idp.users_file = Some(need()?.into()),
            "idp_h_grp" => self.idp.group_header = Some(need()?.to_ascii_lowercase()),
            "idp_gsep" | "idp_h_sep" => self.idp.group_separators = need()?.to_owned(),
            "idp_adm" => {
                self.idp_admins = csv(need()?)
                    .map(|u| UserName::new(u).map_err(|e| format!("{u:?} {e}")))
                    .collect::<Result<_, _>>()?
            }
            "stats" if flag() => self.stats.on = true,
            "stats_u" => {
                self.stats.users = csv(need()?)
                    .map(|u| UserName::new(u).map_err(|e| format!("{u:?} {e}")))
                    .collect::<Result<_, _>>()?
            }
            "nos_hdd" if flag() => self.stats.no_disk = true,
            "nos_vol" if flag() => self.stats.no_vol = true,
            "nos_unf" if flag() => self.stats.no_unfinished = true,
            // nothing to switch off: these groups are never reported (see `Stats`)
            "nos_vst" | "nos_dup" if flag() => {}
            "grp_all" => self.all_users_group = need()?.to_owned(),
            "no_bauth" if flag() => self.basic_auth = false,
            "bauth_last" if flag() => self.basic_auth_last = true,
            "ah_alg" => self.legacy_hash = LegacyHashAlg::parse(need()?)?,
            "ah_salt" => self.legacy_salt = s(need()?),
            "ban_pw" => self.ban_pw = BanPolicy::parse(need()?)?,
            "ban_pwc" => self.strikes.pwc = BanPolicy::parse(need()?)?,
            "ban_404" => self.strikes.e404 = BanPolicy::parse(need()?)?,
            "ban_403" => self.strikes.e403 = BanPolicy::parse(need()?)?,
            "ban_422" => self.strikes.e422 = BanPolicy::parse(need()?)?,
            "ban_url" => self.strikes.url = BanPolicy::parse(need()?)?,
            "sus_urls" => self.strikes.sus_urls = pattern(value.unwrap_or(""))?,
            "nonsus_urls" => self.strikes.nonsus_urls = pattern(value.unwrap_or(""))?,
            "dont_ban" => self.strikes.dont_ban = DontBan::parse(need()?)?,
            "logout" => self.session_idle = hours(need()?)?,
            "logout_max" => self.session_max = hours(need()?)?,
            "hist" => self.hist = Some(PathBuf::from(need()?)),
            "shr" => {
                let v = VPath::parse(need()?).map_err(|e| e.to_string())?;
                if v.segments().count() > 1 {
                    return Err("must be a single folder name, like /share".into());
                }
                self.shares = Some(v).filter(|v| !v.is_root())
            }
            "shr_db" => self.share_db = Some(PathBuf::from(need()?)),
            "nc" => {
                let n: usize = need()?
                    .parse()
                    .map_err(|_| "expected a number".to_owned())?;
                if n == 0 {
                    return Err("nc must be at least 1".into());
                }
                self.max_connections = n;
            }
            "loris" | "aclose" => {
                return Ok(Outcome::Warn(WarningKind::NotImplemented {
                    key: key.into(),
                    reason: "per-client connection policing is not ported (behind a reverse proxy every connection has the proxy's address); s-thead/s-tbody and nc bound connections",
                }));
            }
            "s_thead" => {
                let s: u64 = need()?.parse().map_err(|_| "expected seconds".to_owned())?;
                if s == 0 {
                    return Err("s-thead must be at least 1 second".into());
                }
                self.header_timeout = Duration::from_secs(s);
            }
            "s_tbody" => {
                let s: f64 = need()?.parse().map_err(|_| "expected seconds".to_owned())?;
                if !(s.is_finite() && s >= 0.0) {
                    return Err("expected seconds (0 = never)".into());
                }
                self.idle_timeout = (s > 0.0).then(|| Duration::from_secs_f64(s));
            }
            "acao" => {
                self.acao = csv(need()?)
                    .filter(|o| *o != "*")
                    .map(str::to_owned)
                    .collect()
            }
            "allow_csrf" => {
                return Ok(Outcome::Warn(WarningKind::NotImplemented {
                    key: key.into(),
                    reason: "cross-site requests stay refused; list trusted origins in `acao` instead",
                }));
            }
            "chpw" if flag() => self.chpw.on = true,
            "chpw_db" => self.chpw.db = Some(PathBuf::from(need()?)),
            "chpw_len" => {
                self.chpw.min_len = need()?
                    .parse()
                    .map_err(|_| "expected a length".to_owned())?
            }
            "chpw_no" => {
                for u in csv(need()?) {
                    self.chpw
                        .deny
                        .push(UserName::new(u).map_err(|e| format!("{u:?} {e}"))?);
                }
            }
            "chpw_v" => {} // upstream's startup summary verbosity; ours logs one line
            "shr_adm" => {
                self.share_admins = csv(need()?)
                    .map(|u| UserName::new(u).map_err(|e| format!("{u:?} {e}")))
                    .collect::<Result<_, _>>()?
            }
            "shr_who" => {
                self.share_who = match need()? {
                    "no" => ShareWho::Nobody,
                    "a" => ShareWho::Admins,
                    "auth" => ShareWho::Auth,
                    v => return Err(format!("{v:?}: expected no, a or auth")),
                }
            }
            "shr_rt" => {
                let m: f64 = need()?.parse().map_err(|_| "minutes expected".to_owned())?;
                if !(m >= 0.0 && m.is_finite()) {
                    return Err("must be >= 0 minutes".into());
                }
                self.share_revive = Duration::from_secs_f64(m * 60.0);
            }
            "shr_site" => self.share_site = s(need()?),
            "shr_pw_ip" => self.share_rules.pw_per_ip = FailLimit::parse(need()?)?,
            "shr_pw_key" => self.share_rules.pw_per_key = FailLimit::parse(need()?)?,
            "shr_unlock" => self.share_rules.unlock_ttl = hours(need()?)?,
            "shr_kmin" => {
                let n: usize = need()?
                    .parse()
                    .map_err(|_| "a length expected".to_owned())?;
                if !(1..=SHARE_KEY_MAX_LEN).contains(&n) {
                    return Err(format!("must be 1..={SHARE_KEY_MAX_LEN}"));
                }
                self.share_rules.key_min_len = n;
            }
            "shr_exp_max" => {
                let m: f64 = need()?.parse().map_err(|_| "minutes expected".to_owned())?;
                if !(m >= 0.0 && m.is_finite()) {
                    return Err("must be >= 0 minutes (0 = no limit)".into());
                }
                self.share_rules.max_lifetime =
                    (m > 0.0).then(|| Duration::from_secs_f64(m * 60.0));
            }
            "ups_when" if flag() => self.upload_times_public = true,
            "nih" if flag() => self.hide_name = true,
            "no_acode" if flag() => self.acode.enabled = false,
            "q_opus" => {
                let k: u32 = need()?.parse().map_err(|_| "kbit/s expected".to_owned())?;
                if k != 0 && !(6..=510).contains(&k) {
                    return Err("opus takes 6..510 kbit/s (0 = off)".into());
                }
                self.acode.opus_kbps = k;
            }
            "q_mp3" => self.acode.mp3 = Mp3Quality::parse(need()?)?,
            "allow_flac" if flag() => self.acode.flac = true,
            "allow_wav" if flag() => self.acode.wav = true,
            "no_caf" if flag() => self.acode.caf = false,
            "no_owa" if flag() => self.acode.owa = false,
            "ac_convt" => {
                let t: f64 = need()?.parse().map_err(|_| "seconds expected".to_owned())?;
                if !(t > 0.0 && t.is_finite()) {
                    return Err("must be > 0 seconds".into());
                }
                self.acode.timeout = Duration::from_secs_f64(t);
            }
            "ac_maxage" => self.acode.max_age = secs_or_off(need()?)?,
            "no_bacode" if flag() => {
                return Ok(Outcome::Warn(WarningKind::NotImplemented {
                    key: key.into(),
                    reason: "transcoding inside zip/tar downloads is not ported, so there is nothing to turn off",
                }));
            }
            "unpost" => {
                let n: u64 = need()?.parse().map_err(|_| "seconds expected".to_owned())?;
                self.unpost = Duration::from_secs(n);
            }
            "snap_drop" => {
                let m: f64 = need()?.parse().map_err(|_| "minutes expected".to_owned())?;
                if !(m > 0.0 && m.is_finite()) {
                    return Err("must be > 0 minutes".into());
                }
                self.snap_drop = Duration::from_secs_f64(m * 60.0);
            }
            "fetch" if flag() => self.fetch.enabled = true,
            "fetch_accs" => self.fetch.accounts = csv(need()?).map(str::to_owned).collect(),
            "fetch_dir" => {
                self.fetch.dir = Some(VPath::parse(need()?).map_err(|e| e.to_string())?);
            }
            "fetch_max" => {
                self.fetch.at_once = need()?
                    .parse()
                    .ok()
                    .filter(|n| (1..=50).contains(n))
                    .ok_or("expected a number from 1 to 50")?;
            }
            "fetch_maxsize" => self.fetch.max_size = volflags::size_gib(need()?)?,
            "fetch_lan" => {
                self.fetch.lan = match need()? {
                    "yes" | "any" => FetchLan::Any,
                    v => FetchLan::Nets(
                        csv(v)
                            .map(|s| {
                                s.parse::<IpNet>()
                                    .or_else(|_| s.parse::<IpAddr>().map(IpNet::from))
                                    .map_err(|_| {
                                        format!("{s:?} is not a network, like 192.168.1.0/24")
                                    })
                            })
                            .collect::<Result<_, _>>()?,
                    ),
                }
            }
            "fetch_qbt" => {
                let v = need()?;
                if !(v.starts_with("http://") || v.starts_with("https://")) {
                    return Err("expected an address like http://qbittorrent:8080".into());
                }
                self.fetch.qbt_url = Some(v.to_owned());
            }
            "fetch_qbt_user" => self.fetch.qbt_user = s(need()?),
            "fetch_qbt_pw" => self.fetch.qbt_password = Some(crate::Secret::parse(need()?)),
            "fetch_qbt_map" => {
                for pair in csv(need()?) {
                    let (a, b) = pair.split_once('=').ok_or("expected FOLDER=PATH")?;
                    let a = VPath::parse(a.trim()).map_err(|e| e.to_string())?;
                    let b = b.trim().trim_end_matches('/');
                    if !b.starts_with('/') {
                        return Err(
                            "qBittorrent's side must be a full path, like /downloads".into()
                        );
                    }
                    self.fetch.qbt_folders.push((a, b.to_owned()));
                }
            }
            "wopi" if flag() => self.wopi.enabled = true,
            "wopi_url" => self.wopi.client_url = s(need()?),
            "wopi_api" => self.wopi.api_url = s(need()?),
            "wopi_urls" => {
                let (h, u) = need()?.split_once('=').ok_or("expected HOST=URL")?;
                let (h, u) = (h.trim().to_ascii_lowercase(), u.trim().to_owned());
                if h.is_empty() || u.is_empty() {
                    return Err("expected HOST=URL".into());
                }
                self.wopi.client_urls.push((h, u));
            }
            "wopi_accs" => self.wopi.accounts = csv(need()?).map(str::to_owned).collect(),
            "wopi_crt" => {
                self.wopi.crt = match need()? {
                    "no" => WopiCrt::Insecure,
                    p => WopiCrt::CaFile(PathBuf::from(p)),
                }
            }
            "wopi_crt_icn" => {
                return Ok(Outcome::Warn(WarningKind::NotImplemented {
                    key: key.into(),
                    reason: "the editor's certificate name is always checked; give it a certificate for its name, or `wopi-crt: no`",
                }));
            }
            "wopi_ttl" => {
                let n: u64 = need()?.parse().map_err(|_| "seconds expected".to_owned())?;
                if n == 0 {
                    return Err("must be > 0 seconds".into());
                }
                self.wopi.ttl = Duration::from_secs(n);
            }
            "wopi_wdel" if flag() => self.wopi.write_needs_delete = true,
            "wopi_salt" => self.wopi.salt = s(need()?),
            "wopi_gate" if flag() => self.wopi.gate = true,
            "th_mt" => {
                self.thumbs.workers = need()?
                    .trim()
                    .parse()
                    .map_err(|_| "expected a number of threads")?
            }
            "th_maxage" => self.thumbs.max_age = secs_or_off(need()?)?,
            "th_clean" => self.thumbs.clean = secs_or_off(need()?)?,
            "th_covers" => self.thumbs.covers = csv(need()?).map(str::to_owned).collect(),
            "th_no_jxl" => self.thumbs.no_jxl = true,
            "th_pre_rl" => {
                self.thumbs.pregen_log = Duration::from_secs(
                    need()?
                        .trim()
                        .parse::<u64>()
                        .map_err(|_| "expected seconds")?
                        .max(1),
                )
            }
            "th_r_vips" | "th_r_pil" | "th_r_ffi" | "th_r_ffv" | "th_dec" => {
                return Ok(Outcome::Warn(WarningKind::NotImplemented {
                    key: key.into(),
                    reason: "decoders are chosen per format (pure Rust in-process, ffmpeg/pdftoppm sandboxed); see docs/THUMBNAILS.md",
                }));
            }
            "ui" => match need()? {
                // the built-in Svelte app is the only UI; `native`/`web` are accepted as a no-op
                "native" | "web" => {}
                "stock" => {
                    return Ok(Outcome::Warn(WarningKind::NotImplemented {
                        key: key.into(),
                        reason: "the stock copyparty UI is not included; the built-in app is served",
                    }));
                }
                v => return Err(format!("{v:?}: expected native")),
            },
            "lo" => self.log.file = s(need()?),
            "q" if flag() => self.log.quiet = true,
            "ansi" if flag() => self.log.color = LogColor::Always,
            "no_ansi" if flag() => self.log.color = LogColor::Never,
            "log_utc" if flag() => self.log.utc = true,
            "lo_keep" => {
                let days: u64 = need()?
                    .parse()
                    .map_err(|_| "expected a number of days (0 = keep forever)")?;
                self.log.keep = (days > 0).then(|| Duration::from_secs(days * 86400));
            }
            "lf_url" => self.log.skip_url = pattern(need()?)?,
            // ours never colours the file, flushes per batch of lines, and reopens on SIGHUP
            "flo" | "no_logflush" | "logrot_sig" => {}
            "rlo" | "log_tdec" | "log_date" => {
                return Ok(Outcome::Warn(WarningKind::NotImplemented {
                    key: key.into(),
                    reason: "the log's line format is fixed: the date and milliseconds in the file, the time on the terminal (docs/LOGGING.md)",
                }));
            }
            // `ver` still has an effect (the app's control panel shows the version).
            "ver" if flag() => self.stock.show_version = true,
            // Cosmetics of the removed server-rendered HTML pages: accepted (so an upstream config
            // keeps loading) but ignored — the only UI is the built-in Svelte app.
            "spinner" | "no_robots" | "force_js" | "bname" | "doctitle" | "lang" | "theme"
            | "favico" | "html_head" => {
                return Ok(Outcome::Warn(WarningKind::NotImplemented {
                    key: key.into(),
                    reason: "a cosmetic of the stock HTML pages, which are gone; the built-in app is the only UI",
                }));
            }
            "k304" => self.stock.k304 = Switch304::parse(need()?)?,
            "no304" => self.stock.no304 = Switch304::parse(need()?)?,
            "dl_list" => self.stock.dl_list = DlList::parse(need()?)?,
            "th_extract" => {
                return Ok(Outcome::Warn(WarningKind::NotImplemented {
                    key: key.into(),
                    reason: "external thumbnail scripts are not run; office previews are built in (EO_CONVERTER/EO_JWT_SECRET for rendering)",
                }));
            }
            "wram" => {
                return Ok(Outcome::Warn(WarningKind::NotImplemented {
                    key: key.into(),
                    reason: "upstream's write-protection of tmpfs volumes is not ported; writes to RAM-backed volumes are allowed",
                }));
            }
            "z" | "zm" | "zs" | "mdns" | "ssdp" => {
                return Ok(Outcome::Warn(WarningKind::NotImplemented {
                    key: key.into(),
                    reason: "zeroconf/mDNS/SSDP announcing is out of scope",
                }));
            }
            _ => match volflags::parse(key, value)? {
                Some(vf) => self.vol_defaults.push(vf),
                None => return Ok(Outcome::Warn(WarningKind::UnknownOption(key.into()))),
            },
        }
        Ok(Outcome::Set)
    }
}

/// Seconds; 0 = off.
fn secs_or_off(v: &str) -> Result<Option<Duration>, String> {
    let n: u64 = v
        .trim()
        .parse()
        .map_err(|_| format!("{v:?} is not a number of seconds"))?;
    Ok((n > 0).then(|| Duration::from_secs(n)))
}

/// A positive number of hours (`logout`, `logout-max`), fractions allowed.
fn hours(v: &str) -> Result<Duration, String> {
    let h: f64 = v.parse().map_err(|_| "hours expected".to_owned())?;
    if !(h > 0.0 && h.is_finite() && h < 1e7) {
        return Err("must be > 0 hours".into());
    }
    Ok(Duration::from_secs_f64(h * 3600.0))
}

fn csv(v: &str) -> impl Iterator<Item = &str> {
    v.split(',').map(str::trim).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusted_proxies() {
        let t = TrustedProxies::parse("10.89.2.1/32").unwrap();
        assert!(t.contains("10.89.2.1".parse().unwrap()));
        assert!(t.contains("::ffff:10.89.2.1".parse().unwrap()));
        assert!(!t.contains("10.89.2.2".parse().unwrap()));
        assert!(TrustedProxies::Lan.contains("192.168.1.4".parse().unwrap()));
        assert!(!TrustedProxies::Lan.contains("8.8.8.8".parse().unwrap()));
        assert!(TrustedProxies::parse("nope").is_err());
    }

    #[test]
    fn ban_policy() {
        let b = BanPolicy::parse("9,60,1440").unwrap().unwrap();
        assert_eq!(
            (b.max_failures, b.window.as_secs(), b.ban.as_secs()),
            (9, 3600, 86400)
        );
        assert_eq!(BanPolicy::parse("no").unwrap(), None);
        assert!(BanPolicy::parse("1,2").is_err());
    }
}

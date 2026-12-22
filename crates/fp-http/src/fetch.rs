//! The Downloads page's API (docs/DOWNLOADS.md):
//! - `GET /.cpr/fetch`: the downloads the caller may see, qBittorrent's torrents among them;
//! - `POST /.cpr/fetch/check` `{text}`: what a pasted text would download, without starting it;
//! - `POST /.cpr/fetch` `{text, dir?, name?, torrent?, options?}`: starts it;
//! - `GET /.cpr/fetch/<id>`: a torrent's files, trackers and peers;
//! - `POST /.cpr/fetch/<id>` `{action, value?}`: `pause`, `resume`, `remove`, for a torrent also
//!   `remove-files` and what [`change`] reads;
//! - `POST /.cpr/fetch/qbittorrent` `{action, value?}`: `limits`, `slow`; for admins.
//!
//! For admins and the accounts in `fetch-accs`. A download goes only where its owner may write,
//! checked when it is added and again when it runs; everyone else's downloads are for admins.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Body;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use cap_std::fs::{Dir, DirBuilder, DirBuilderExt as _, MetadataExt as _};
use serde::{Deserialize, Serialize};

use fp_auth::Via;
use fp_config::{FetchLan, GroupName, Perms, Secret, UserName, VPath};
use fp_fetch::qbit::{
    AddOptions, Change, Client, Folders, Overview, QbitError, Queue, Source, Torrent,
};
use fp_fetch::{Extras, Fetcher, Item, Owner, Task};

use crate::ctx::Ctx;
use crate::{ApiError, AppState};

/// A pasted text and a torrent file fit; a torrent for a huge library is a few MB.
const MAX_BODY: usize = 24 << 20;
/// Every torrent fileparty adds carries this tag, and one that names who asked.
const TAG: &str = "fileparty";
/// Several open pages share one answer of qBittorrent.
const LIST_FOR: Duration = Duration::from_millis(1500);

type Listed = Result<Arc<Overview>, String>;

pub struct FetchState {
    fetcher: Fetcher,
    qbit: Option<Arc<Client>>,
    folders: Folders,
    listed: Mutex<Option<(Instant, Listed)>>,
}

/// The folder `name` in `dir` itself, not one a symlink of that name leads to.
fn real_dir(dir: &Dir, name: &str) -> std::io::Result<Dir> {
    let there = dir.symlink_metadata(name)?;
    let d = dir.open_dir(name)?;
    let got = d.dir_metadata()?;
    if there.is_dir() && (there.dev(), there.ino()) == (got.dev(), got.ino()) {
        Ok(d)
    } else {
        Err(std::io::Error::other("the staging folder is not a folder"))
    }
}

/// Where downloads go: the owner's own folders, with the owner's permissions of the moment.
struct Place(AppState);

impl Place {
    fn folder(&self, t: &Task) -> Result<fp_vfs::Resolved, String> {
        let snap = self.0.snap.load_full();
        let gone = || format!("{} is not an account any more", t.owner.user);
        let user = UserName::new(&t.owner.user).map_err(|_| gone())?;
        let groups = t
            .owner
            .groups
            .iter()
            .filter_map(|g| GroupName::new(g).ok())
            .collect();
        let id = snap
            .vfs
            .stored_identity(&user, &groups, None)
            .ok_or_else(gone)?;
        let vp = VPath::parse(&t.dir).map_err(|e| e.to_string())?;
        snap.vfs
            .resolve(&vp, &id, Perms::WRITE)
            .map_err(|_| format!("{} may not write to /{}", t.owner.user, t.dir))
    }

    fn staging(t: &Task) -> String {
        format!("{}{}", fp_vfs::STAGING_PREFIX, t.id)
    }
}

impl fp_fetch::Target for Place {
    fn open(&self, t: &Task) -> Result<std::fs::File, String> {
        let dir = self
            .folder(t)?
            .open_dir()
            .map_err(|e| format!("cannot open /{}: {e}", t.dir))?;
        let name = Place::staging(t);
        let mut b = DirBuilder::new();
        b.mode(0o700);
        match dir.create_dir_with(&name, &b) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(format!("cannot write to /{}: {e}", t.dir));
            }
            _ => {}
        }
        real_dir(&dir, &name)
            .map(Dir::into_std_file)
            .map_err(|e| format!("cannot write to /{}: {e}", t.dir))
    }

    fn finish(&self, t: &Task, staged: &str, name: &str) -> Result<String, String> {
        let folder = self.folder(t)?;
        let from = folder
            .open_dir()
            .and_then(|d| real_dir(&d, &Place::staging(t)))
            .map_err(|e| e.to_string())?;
        let who = fp_up2k::Uploader {
            ip: t.owner.ip.clone(),
            user: Some(t.owner.user.clone()),
            may_delete: false,
            life: None,
        };
        let _busy = self.0.busy();
        self.0
            .up2k
            .adopt(&folder, &from, staged, name, &who)
            .map_err(|e| e.to_string())
    }

    fn discard(&self, t: &Task) {
        // the owner may have lost the folder meanwhile: nothing to clean up then
        if let Ok(d) = self
            .folder(t)
            .and_then(|f| f.open_dir().map_err(|e| e.to_string()))
        {
            let _ = d.remove_dir_all(Place::staging(t));
        }
    }
}

impl AppState {
    /// Turns the Downloads page on, when the config asks for it. Inside the runtime.
    pub async fn with_fetch(mut self) -> Result<AppState, String> {
        let g = self.snap.load().config.global.clone();
        let f = g.fetch;
        if !f.enabled {
            return Ok(self);
        }
        let tools = fp_fetch::Tools::discover();
        for (what, there) in [
            ("aria2c", tools.aria2.is_some()),
            ("curl", tools.curl.is_some()),
        ] {
            if !there {
                tracing::warn!("downloads: {what} is not installed; some links cannot be fetched");
            }
        }
        let password = match f.qbt_password {
            Some(Secret::Plain(p)) => Some(p),
            Some(Secret::File(p)) => Some(
                std::fs::read_to_string(&p)
                    .map_err(|e| format!("fetch-qbt-pw: {}: {e}", p.display()))?
                    .trim()
                    .to_owned(),
            ),
            Some(_) => return Err("fetch-qbt-pw: give the password itself, or file:/path".into()),
            None => None,
        };
        let state = g.hist.map(|h| h.join(fp_fetch::STATE_NAME));
        if state.is_none() {
            tracing::warn!("downloads: no `hist`, so the list is lost at a restart");
        }
        let policy = match f.lan {
            FetchLan::Any => fp_fetch::Policy {
                any: true,
                also: Vec::new(),
            },
            FetchLan::Nets(also) => fp_fetch::Policy { any: false, also },
        };
        let set = fp_fetch::Settings {
            tools,
            policy,
            at_once: f.at_once,
            max_size: f.max_size,
            state,
        };
        let fetcher = Fetcher::start(set, Box::new(Place(self.clone())))
            .await
            .map_err(|e| format!("downloads: {e}"))?;
        tracing::info!(
            qbittorrent = f.qbt_url.as_deref().unwrap_or("off"),
            "downloads on"
        );
        self.fetch = Some(Arc::new(FetchState {
            fetcher,
            qbit: f.qbt_url.map(|url| {
                Arc::new(Client::new(fp_fetch::qbit::Settings {
                    url,
                    user: f.qbt_user,
                    password,
                }))
            }),
            folders: Folders(
                f.qbt_folders
                    .into_iter()
                    .map(|(a, b)| (a.as_str().to_owned(), b))
                    .collect(),
            ),
            listed: Mutex::new(None),
        }));
        Ok(self)
    }
}

/// `ctx`'s user, when they may use the page.
fn user(ctx: &Ctx) -> Result<&UserName, ApiError> {
    let u = ctx.id.user.as_ref().ok_or(ApiError::Unauthorized)?;
    let listed = &ctx.snap.config.global.fetch.accounts;
    if ctx.is_admin_somewhere() || listed.iter().any(|a| a == "*" || a == u.as_str()) {
        Ok(u)
    } else {
        Err(ApiError::Forbidden)
    }
}

/// Whether the app shows the page to this viewer.
pub(crate) fn allowed(ctx: &Ctx) -> bool {
    ctx.snap.config.global.fetch.enabled && user(ctx).is_ok()
}

/// The tag for torrents `u` asked for (a comma would make it two).
fn tag_of(u: &UserName) -> String {
    format!("{TAG}:{}", u.as_str().replace(',', "_"))
}

fn say(e: QbitError) -> ApiError {
    ApiError::Rejected(StatusCode::BAD_GATEWAY, e.to_string())
}

fn conflict(why: &str) -> ApiError {
    ApiError::Rejected(StatusCode::CONFLICT, why.into())
}

/// A download or torrent as the page shows it.
#[derive(Serialize)]
struct Row {
    /// `<n>` or `t<hash>`
    id: String,
    kind: &'static str,
    title: String,
    /// Where from, without passwords.
    from: Option<String>,
    engine: &'static str,
    state: &'static str,
    error: Option<String>,
    done: u64,
    total: Option<u64>,
    speed: u64,
    up: u64,
    eta: Option<i64>,
    /// The folder, as a path here; `None` when it is outside every folder shared here.
    dir: Option<String>,
    /// The finished file or folder, as a path here.
    path: Option<String>,
    added: i64,
    finished: Option<i64>,
    owner: Option<String>,
    peers: Option<i64>,
    /// Bytes a second at most.
    limit: Option<u64>,
    /// What only torrents have.
    #[serde(skip_serializing_if = "Option::is_none")]
    torrent: Option<Swarm>,
}

/// A torrent's numbers beyond those of any download.
#[derive(Serialize)]
struct Swarm {
    /// Nothing moves for now: no peer has what is missing, or wants what is here.
    stalled: bool,
    /// Finished, and its files moved away since.
    moved: bool,
    seeds: i64,
    leechs: i64,
    seeds_all: i64,
    leechs_all: i64,
    ratio: f64,
    /// `None`: as qBittorrent's settings say.
    ratio_limit: Option<f64>,
    downloaded: i64,
    uploaded: i64,
    availability: f64,
    category: String,
    /// Without the ones fileparty puts there.
    tags: Vec<String>,
    /// The host only: the address can carry the owner's key.
    tracker: String,
    queue: i64,
    dl_limit: i64,
    up_limit: i64,
    sequential: bool,
    first_last: bool,
    forced: bool,
    super_seeding: bool,
    seeding_time: i64,
    time_active: i64,
    last_activity: i64,
}

fn ours(tag: &str) -> bool {
    tag.strip_prefix(TAG)
        .is_some_and(|r| r.is_empty() || r.starts_with(':'))
}

fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let h = rest.split(['/', '?', '#']).next().unwrap_or("");
    let h = h.rsplit('@').next().unwrap_or("");
    match h.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => h.to_owned(),
        _ => h.to_owned(),
    }
}

fn row(t: Task) -> Row {
    use fp_fetch::State as S;
    let left = t.progress.total.map(|n| n.saturating_sub(t.progress.done));
    Row {
        id: t.id.to_string(),
        kind: "file",
        title: t.title(),
        from: Some(t.req.shown_url()),
        engine: match t.engine {
            fp_fetch::Engine::Aria2 => "aria2",
            fp_fetch::Engine::Curl => "curl",
        },
        state: match t.state {
            S::Queued => "queued",
            S::Running => "downloading",
            S::Paused => "paused",
            S::Done => "done",
            S::Failed => "failed",
        },
        error: t.error,
        done: t.progress.done,
        total: t.progress.total,
        speed: t.progress.speed,
        up: 0,
        eta: left
            .filter(|_| t.progress.speed > 0)
            .map(|l| (l / t.progress.speed) as i64),
        path: t
            .file
            .as_ref()
            .map(|f| format!("/{}", fp_vfs::join_rel(&t.dir, f))),
        dir: Some(format!("/{}", t.dir)),
        added: t.added,
        finished: t.finished,
        owner: Some(t.owner.user),
        peers: None,
        limit: t.req.limit,
        torrent: None,
    }
}

fn torrent_row(t: &Torrent, folders: &Folders, seen: impl Fn(&str) -> bool) -> Row {
    use fp_fetch::qbit::State as S;
    let state = t.state();
    let here = |p: &str| folders.ours(p).filter(|v| seen(v)).map(|v| format!("/{v}"));
    let size = u64::try_from(t.size).unwrap_or(0);
    let owner = t
        .tags
        .split(',')
        .find_map(|x| x.trim().strip_prefix(TAG)?.strip_prefix(':'))
        .map(str::to_owned);
    Row {
        id: format!("t{}", t.hash),
        kind: "torrent",
        title: t.name.clone(),
        from: None,
        engine: "qbittorrent",
        state: match state {
            S::Queued => "queued",
            S::Downloading => "downloading",
            S::Searching => "searching",
            S::Checking => "checking",
            S::Paused => "paused",
            S::Seeding => "seeding",
            S::Done => "done",
            S::Failed => "failed",
        },
        error: (state == S::Failed).then(|| match t.state.as_str() {
            "missingFiles" => "its files are gone from the disk".to_owned(),
            _ => "qBittorrent reports an error; see its own page".to_owned(),
        }),
        done: (t.progress.clamp(0.0, 1.0) * size as f64) as u64,
        total: Some(size).filter(|s| *s > 0),
        speed: u64::try_from(t.dlspeed).unwrap_or(0),
        up: u64::try_from(t.upspeed).unwrap_or(0),
        // 8640000: qBittorrent's "never"
        eta: Some(t.eta).filter(|e| state == S::Downloading && (1..8_640_000).contains(e)),
        dir: here(&t.save_path),
        path: (t.progress >= 1.0 && !t.moved())
            .then(|| here(&t.content_path))
            .flatten(),
        added: t.added_on,
        finished: Some(t.completion_on).filter(|c| *c > 0),
        owner,
        peers: Some(t.num_seeds + t.num_leechs),
        limit: u64::try_from(t.dl_limit).ok().filter(|n| *n > 0),
        torrent: Some(Swarm {
            stalled: t.state.starts_with("stalled"),
            moved: t.moved(),
            seeds: t.num_seeds,
            leechs: t.num_leechs,
            seeds_all: t.num_complete.max(0),
            leechs_all: t.num_incomplete.max(0),
            ratio: t.ratio,
            ratio_limit: Some(t.ratio_limit).filter(|r| *r >= 0.0),
            downloaded: t.downloaded,
            uploaded: t.uploaded,
            availability: t.availability,
            category: t.category.clone(),
            tags: t
                .tags
                .split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty() && !ours(x))
                .map(str::to_owned)
                .collect(),
            tracker: host(&t.tracker),
            queue: t.priority.max(0),
            dl_limit: t.dl_limit.max(0),
            up_limit: t.up_limit.max(0),
            sequential: t.seq_dl,
            first_last: t.f_l_piece_prio,
            forced: t.force_start,
            super_seeding: t.super_seeding,
            seeding_time: t.seeding_time,
            time_active: t.time_active,
            last_activity: t.last_activity,
        }),
    }
}

impl FetchState {
    /// qBittorrent's torrents, asked for at most once in [`LIST_FOR`]. Blocking.
    fn torrents(&self, q: &Client) -> Listed {
        let mut l = self.listed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, r)) = l.as_ref()
            && at.elapsed() < LIST_FOR
        {
            return r.clone();
        }
        let r = q.overview().map(Arc::new).map_err(|e| e.to_string());
        *l = Some((Instant::now(), r.clone()));
        r
    }

    fn forget_list(&self) {
        *self.listed.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// The torrent `hash`, when `who` may see it. Blocking.
    fn torrent(
        &self,
        q: &Client,
        hash: &str,
        who: &UserName,
        admin: bool,
    ) -> Result<Torrent, ApiError> {
        for fresh in [false, true] {
            if fresh {
                self.forget_list();
            }
            let l = self
                .torrents(q)
                .map_err(|e| ApiError::Rejected(StatusCode::BAD_GATEWAY, e))?;
            if let Some(t) = l.torrents.iter().find(|t| t.hash == hash) {
                return match admin || t.tagged(&tag_of(who)) {
                    true => Ok(t.clone()),
                    false => Err(ApiError::NotFound),
                };
            }
        }
        Err(ApiError::NotFound)
    }
}

struct Call {
    ctx: Arc<Ctx>,
    st: Arc<FetchState>,
    body: Body,
}

async fn open(st: &AppState, peer: SocketAddr, req: Request<Body>) -> Result<Call, ApiError> {
    let fetch = st.fetch.clone().ok_or(ApiError::NotFound)?;
    let (parts, body) = req.into_parts();
    let ctx = Ctx::build(st.snap.load_full(), &parts, peer)
        .await
        .map_err(|(e, _)| e)?;
    user(&ctx)?;
    if let crate::cors::Verdict::Foreign(origin) = crate::cors::check(&ctx, &parts.method) {
        tracing::warn!(ip = %ctx.client_ip, origin, "cors-reject {} /.cpr/fetch", parts.method);
        return Err(ApiError::Rejected(
            StatusCode::FORBIDDEN,
            "rejected by cors-check (see fileserver log)".into(),
        ));
    }
    Ok(Call {
        ctx: Arc::new(ctx),
        st: fetch,
        body,
    })
}

impl Call {
    async fn json<T: serde::de::DeserializeOwned>(&mut self) -> Result<T, ApiError> {
        let b = axum::body::to_bytes(std::mem::take(&mut self.body), MAX_BODY)
            .await
            .map_err(|_| ApiError::TooLarge)?;
        serde_json::from_slice(&b).map_err(|e| ApiError::Invalid(e.to_string()))
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
}

fn reply(r: Result<Response, ApiError>) -> Response {
    r.unwrap_or_else(|e| e.into_response_for(true))
}

pub async fn list(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request<Body>,
) -> Response {
    let run = async {
        let c = open(&st, peer, req).await?;
        let me = user(&c.ctx)?.clone();
        let admin = c.ctx.is_admin_somewhere();
        let mut rows: Vec<Row> =
            c.st.fetcher
                .tasks()
                .into_iter()
                .filter(|t| admin || t.owner.user == me.as_str())
                .map(row)
                .collect();
        let mut qbit = serde_json::Value::Null;
        // a listing only: the page asks every few seconds
        if let Some(q) = c.st.qbit.clone() {
            let (fs, ctx) = (c.st.clone(), c.ctx.clone());
            let got = tokio::task::spawn_blocking(move || {
                let list = fs.torrents(&q)?;
                let tag = tag_of(&me);
                let seen = |v: &str| {
                    VPath::parse(v)
                        .is_ok_and(|vp| ctx.snap.vfs.resolve(&vp, &ctx.id, Perms::READ).is_ok())
                };
                let rows = list
                    .torrents
                    .iter()
                    .filter(|t| admin || t.tagged(&tag))
                    .map(|t| torrent_row(t, &fs.folders, seen))
                    .collect::<Vec<_>>();
                Ok::<_, String>((rows, list))
            })
            .await
            .map_err(|e| ApiError::Internal(e.to_string()))?;
            let folders: Vec<String> =
                c.st.folders
                    .0
                    .iter()
                    .map(|(a, _)| format!("/{a}"))
                    .collect();
            qbit = match got {
                Ok((t, all)) => {
                    rows.extend(t);
                    let tags: Vec<&String> = all.tags.iter().filter(|t| !ours(t)).collect();
                    serde_json::json!({
                        "ok": true,
                        "folders": folders,
                        "categories": all.categories,
                        "tags": tags,
                        // the traffic of everyone's torrents: for admins
                        "server": admin.then_some(&all.server),
                    })
                }
                Err(e) => serde_json::json!({ "ok": false, "error": e, "folders": folders }),
            };
        }
        rows.sort_by(|a, b| b.added.cmp(&a.added).then_with(|| b.id.cmp(&a.id)));
        let g = &c.ctx.snap.config.global.fetch;
        let tools = c.st.fetcher.tools();
        Ok(Json(serde_json::json!({
            "rows": rows,
            "qbittorrent": qbit,
            "dir": g.dir.as_ref().map(|d| format!("/{}", d.as_str())),
            "aria2": tools.aria2.is_some(),
            "curl": tools.curl.is_some(),
            "admin": admin,
            // how the server is set, for the control panel
            "set": admin.then(|| serde_json::json!({
                "at_once": g.at_once,
                "max_size": g.max_size,
                "accounts": g.accounts,
                "lan": match &g.lan {
                    FetchLan::Any => vec!["*".to_owned()],
                    FetchLan::Nets(n) => n.iter().map(ToString::to_string).collect(),
                },
            })),
        }))
        .into_response())
    };
    reply(run.await)
}

#[derive(Deserialize)]
struct Check {
    text: String,
}

/// What each part of a pasted text is.
#[derive(Serialize)]
struct Found {
    kind: &'static str,
    title: String,
    from: Option<String>,
    engine: Option<&'static str>,
    error: Option<String>,
}

fn magnet_title(link: &str) -> String {
    if !link.starts_with("magnet:") {
        return fp_fetch::name::from_url(link);
    }
    let part = |k: &str| {
        link.split(['?', '&'])
            .find_map(|p| p.strip_prefix(k))
            .filter(|v| !v.is_empty())
    };
    part("dn=")
        .map(|n| {
            percent_encoding::percent_decode_str(&n.replace('+', " "))
                .decode_utf8_lossy()
                .into_owned()
        })
        .or_else(|| part("xt=urn:btih:").map(str::to_owned))
        .unwrap_or_else(|| "a torrent".into())
}

pub async fn check(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request<Body>,
) -> Response {
    let run = async {
        let mut c = open(&st, peer, req).await?;
        let q: Check = c.json().await?;
        let qbit = c.st.qbit.is_some();
        let found: Vec<Found> = fp_fetch::parse(&q.text)
            .into_iter()
            .map(|i| match i {
                Err(e) => Found {
                    kind: "error",
                    title: String::new(),
                    from: None,
                    engine: None,
                    error: Some(e.0),
                },
                Ok(Item::Torrent(l)) => Found {
                    kind: "torrent",
                    title: magnet_title(&l),
                    from: (!l.starts_with("magnet:")).then_some(l),
                    engine: qbit.then_some("qbittorrent"),
                    error: (!qbit).then(|| NO_QBIT.to_owned()),
                },
                Ok(Item::Http(r)) => {
                    let e = c.st.fetcher.tools().pick(&r);
                    Found {
                        kind: "file",
                        title: r
                            .name
                            .clone()
                            .unwrap_or_else(|| fp_fetch::name::from_url(&r.url)),
                        from: Some(r.shown_url()),
                        engine: e.as_ref().ok().map(|e| match e {
                            fp_fetch::Engine::Aria2 => "aria2",
                            fp_fetch::Engine::Curl => "curl",
                        }),
                        error: e.err(),
                    }
                }
            })
            .collect();
        Ok(Json(serde_json::json!({ "found": found })).into_response())
    };
    reply(run.await)
}

const NO_QBIT: &str = "torrents need qBittorrent, which is not set up on this server (fetch-qbt)";

#[derive(Deserialize)]
struct Add {
    #[serde(default)]
    text: String,
    #[serde(default)]
    dir: String,
    /// The file's name, when one link is added.
    name: Option<String>,
    /// A `.torrent` file, base64.
    torrent: Option<String>,
    /// `paused` and `dl_limit` for any download, the others for torrents.
    #[serde(default)]
    options: AddOptions,
    /// For links.
    #[serde(default)]
    link: Extras,
}

pub async fn add(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request<Body>,
) -> Response {
    let run = async {
        let mut c = open(&st, peer, req).await?;
        let a: Add = c.json().await?;
        let me = user(&c.ctx)?.clone();
        let vp = VPath::parse(&a.dir).map_err(|_| ApiError::BadRequest("invalid folder"))?;
        // with the caller's own limits (a token's folders); checked again when it runs
        let folder = c
            .ctx
            .snap
            .vfs
            .resolve(&vp, &c.ctx.id, Perms::WRITE)
            .map_err(|e| match ApiError::from_vfs(e, true) {
                ApiError::Forbidden => ApiError::Rejected(
                    StatusCode::FORBIDDEN,
                    format!("you may not write to /{}", vp.as_str()),
                ),
                _ => ApiError::Rejected(
                    StatusCode::NOT_FOUND,
                    format!("there is no folder /{} you can save to", vp.as_str()),
                ),
            })?;
        let mut items = fp_fetch::parse(&a.text);
        if let Some(n) = a
            .name
            .as_deref()
            .map(fp_fetch::name::clean)
            .filter(|n| !n.is_empty())
        {
            match items.as_mut_slice() {
                [Ok(Item::Http(r))] => r.name = Some(n),
                _ => return Err(ApiError::BadRequest("a name needs exactly one link")),
            }
        }
        let file = a
            .torrent
            .map(|t| base64::engine::general_purpose::STANDARD.decode(t.trim()))
            .transpose()
            .map_err(|_| ApiError::BadRequest("the torrent file is not base64"))?;
        if items.is_empty() && file.is_none() {
            return Err(ApiError::BadRequest("nothing to download in this text"));
        }
        let owner = Owner {
            user: me.as_str().to_owned(),
            groups: c
                .ctx
                .id
                .groups
                .iter()
                .map(|g| g.as_str().to_owned())
                .collect(),
            ip: c.ctx.client_ip.to_string(),
        };
        let fs = c.st.clone();
        let (options, extras) = (a.options, a.link);
        // the owner's mark is a tag too, and only the server gives it
        let more = match options.tags.trim() {
            "" => String::new(),
            t => match change("tag", &t.into())? {
                Some(Change::AddTags(t)) => format!(",{t}"),
                _ => String::new(),
            },
        };
        let (added, errors) = blocking(move || {
            if !folder.metadata().is_ok_and(|m| m.is_dir()) {
                return Err(ApiError::Rejected(
                    StatusCode::NOT_FOUND,
                    format!("there is no folder /{}", vp.as_str()),
                ));
            }
            let (mut added, mut errors) = (0usize, Vec::<String>::new());
            let tags = format!("{TAG},{}{more}", tag_of(&me));
            let torrent = |s: &Source<'_>| -> Result<(), String> {
                let q = fs.qbit.as_ref().ok_or(NO_QBIT)?;
                let dir = fs.folders.theirs(vp.as_str());
                if dir.is_none() {
                    let known: Vec<String> =
                        fs.folders.0.iter().map(|(a, _)| format!("/{a}")).collect();
                    return Err(match known.is_empty() {
                        true => {
                            "fetch-qbt-map is not set, so qBittorrent cannot save to folders here"
                                .into()
                        }
                        false => format!("qBittorrent can only save in {}", known.join(", ")),
                    });
                }
                if let Source::Link(l) = s
                    && let Some((_, rest)) = l.split_once("://")
                {
                    // qBittorrent fetches this one itself, outside the guard
                    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
                    let host = host.rsplit('@').next().unwrap_or("");
                    let (h, p) = match host.rsplit_once(':') {
                        Some((h, p)) if !p.ends_with(']') => (h, p.parse().unwrap_or(443)),
                        _ => (host, 443),
                    };
                    fs.fetcher.policy().check(h.trim_matches(['[', ']']), p)?;
                }
                q.add(s, dir.as_deref(), &tags, &options)
                    .map_err(|e| e.to_string())
            };
            if let Some(f) = &file {
                match torrent(&Source::File(f)) {
                    Ok(()) => added += 1,
                    Err(e) => errors.push(e),
                }
            }
            for i in items {
                let r = match i {
                    Err(e) => Err(e.0),
                    Ok(Item::Torrent(l)) => torrent(&Source::Link(&l)),
                    Ok(Item::Http(mut r)) => {
                        r.limit = options.dl_limit.filter(|n| *n > 0);
                        let (owner, dir) = (owner.clone(), vp.as_str());
                        extras
                            .apply(&mut r)
                            .and_then(|()| match options.paused {
                                true => fs.fetcher.add_paused(owner, *r, dir),
                                false => fs.fetcher.add(owner, *r, dir),
                            })
                            .map(|_| ())
                    }
                };
                match r {
                    Ok(()) => added += 1,
                    Err(e) => errors.push(e),
                }
            }
            fs.forget_list();
            Ok((added, errors))
        })
        .await?;
        tracing::info!(ip = %c.ctx.client_ip, user = c.ctx.acct(), added, failed = errors.len(), "downloads added");
        let status = if added == 0 {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::CREATED
        };
        let error = (added == 0).then(|| errors.join("; "));
        Ok((
            status,
            Json(serde_json::json!({ "added": added, "errors": errors, "error": error })),
        )
            .into_response())
    };
    reply(run.await)
}

#[derive(Deserialize)]
struct Act {
    action: String,
    #[serde(default)]
    value: serde_json::Value,
}

const BAD_VALUE: ApiError = ApiError::BadRequest("this action needs another value");

/// The change an action asks for (all but `move`, which needs the folders); `None`: no such
/// action.
fn change(action: &str, v: &serde_json::Value) -> Result<Option<Change>, ApiError> {
    let on = || v.as_bool().ok_or(BAD_VALUE);
    let bytes = || v.as_u64().ok_or(BAD_VALUE);
    let text = || {
        v.as_str()
            .map(str::trim)
            .filter(|t| t.len() <= 500 && !t.contains(['\n', '\r']))
            .map(str::to_owned)
            .ok_or(BAD_VALUE)
    };
    // the tags that say whose torrent it is are not the page's to change
    let tags = || {
        let t = text()?;
        match t.is_empty() || t.split(',').any(|t| ours(t.trim())) {
            true => Err(BAD_VALUE),
            false => Ok(t),
        }
    };
    Ok(Some(match action {
        "recheck" => Change::Recheck,
        "reannounce" => Change::Reannounce,
        "queue-top" => Change::Queue(Queue::Top),
        "queue-up" => Change::Queue(Queue::Up),
        "queue-down" => Change::Queue(Queue::Down),
        "queue-bottom" => Change::Queue(Queue::Bottom),
        "toggle-sequential" => Change::ToggleSequential,
        "toggle-first-last" => Change::ToggleFirstLast,
        "force" => Change::ForceStart(on()?),
        "super-seeding" => Change::SuperSeeding(on()?),
        "limit-down" => Change::DownLimit(bytes()?),
        "limit-up" => Change::UpLimit(bytes()?),
        "limit-ratio" => Change::RatioLimit(match v {
            serde_json::Value::Null => None,
            v => Some(
                v.as_f64()
                    .filter(|r| (0.0..=9999.0).contains(r))
                    .ok_or(BAD_VALUE)?,
            ),
        }),
        "category" => Change::Category(text()?),
        "tag" => Change::AddTags(tags()?),
        "untag" => Change::RemoveTags(tags()?),
        "rename" => Change::Rename(text().and_then(|t| match t.is_empty() {
            true => Err(BAD_VALUE),
            false => Ok(t),
        })?),
        "file-priority" => {
            #[derive(Deserialize)]
            struct V {
                files: Vec<u32>,
                priority: u8,
            }
            let v: V = serde_json::from_value(v.clone()).map_err(|_| BAD_VALUE)?;
            if v.files.is_empty() || !matches!(v.priority, 0 | 1 | 6 | 7) {
                return Err(BAD_VALUE);
            }
            Change::FilePriority(v.files, v.priority)
        }
        _ => return Ok(None),
    }))
}

/// More about one torrent, for the page's side panel.
pub async fn details(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request<Body>,
) -> Response {
    let run = async {
        let c = open(&st, peer, req).await?;
        let me = user(&c.ctx)?.clone();
        let admin = c.ctx.is_admin_somewhere();
        let hash = id.strip_prefix('t').ok_or(ApiError::NotFound)?.to_owned();
        let q = c.st.qbit.clone().ok_or(ApiError::NotFound)?;
        let fs = c.st.clone();
        let d = blocking(move || {
            fs.torrent(&q, &hash, &me, admin)?;
            q.details(&hash).map_err(say)
        })
        .await?;
        Ok(Json(d).into_response())
    };
    reply(run.await)
}

/// qBittorrent's own limits, which are everyone's.
async fn act_on_server(c: Call, a: Act) -> Result<Response, ApiError> {
    if !c.ctx.is_admin_somewhere() || c.ctx.via == Via::Token {
        return Err(ApiError::Forbidden);
    }
    let q = c.st.qbit.clone().ok_or(ApiError::NotFound)?;
    let fs = c.st.clone();
    tracing::info!(ip = %c.ctx.client_ip, user = c.ctx.acct(), "qbittorrent: {}", a.action);
    blocking(move || {
        match a.action.as_str() {
            "slow" => q.toggle_slow(),
            "limits" => {
                let n = |k: &str| a.value[k].as_u64().ok_or(BAD_VALUE);
                q.limits(n("down")?, n("up")?)
            }
            _ => return Err(ApiError::BadRequest("unknown action")),
        }
        .map_err(say)?;
        fs.forget_list();
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub async fn act(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request<Body>,
) -> Response {
    let run = async {
        let mut c = open(&st, peer, req).await?;
        let a: Act = c.json().await?;
        let me = user(&c.ctx)?.clone();
        let admin = c.ctx.is_admin_somewhere();
        if id == "qbittorrent" {
            return act_on_server(c, a).await;
        }
        if let Some(hash) = id.strip_prefix('t') {
            // a token is limited to folders, which says nothing about torrents
            if c.ctx.via == Via::Token {
                return Err(ApiError::Forbidden);
            }
            let q = c.st.qbit.clone().ok_or(ApiError::NotFound)?;
            let (fs, hash, ctx) = (c.st.clone(), hash.to_owned(), c.ctx.clone());
            tracing::info!(ip = %c.ctx.client_ip, user = me.as_str(), "torrent {hash}: {}", a.action);
            blocking(move || {
                let t = fs.torrent(&q, &hash, &me, admin)?;
                match a.action.as_str() {
                    "pause" => q.pause(&hash),
                    "resume" => q.resume(&hash),
                    "remove" => q.remove(&hash, false),
                    "remove-files" => q.remove(&hash, true),
                    "move" => {
                        let to = a.value.as_str().ok_or(BAD_VALUE)?;
                        let vp =
                            VPath::parse(to).map_err(|_| ApiError::BadRequest("invalid folder"))?;
                        ctx.snap
                            .vfs
                            .resolve(&vp, &ctx.id, Perms::WRITE)
                            .map_err(|e| ApiError::from_vfs(e, true))?;
                        let dir = fs.folders.theirs(vp.as_str()).ok_or_else(|| {
                            conflict("qBittorrent does not know this folder (fetch-qbt-map)")
                        })?;
                        q.change(&hash, &Change::Move(dir))
                    }
                    other => {
                        let ch = change(other, &a.value)?
                            .ok_or(ApiError::BadRequest("unknown action"))?;
                        // a category can have a folder of its own, which this account may not
                        // write to
                        if t.auto_tmm && !admin && matches!(ch, Change::Category(_)) {
                            q.change(&hash, &Change::OwnFolder).map_err(say)?;
                        }
                        q.change(&hash, &ch)
                    }
                }
                .map_err(say)?;
                fs.forget_list();
                Ok(())
            })
            .await?;
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        let n: u64 = id.parse().map_err(|_| ApiError::NotFound)?;
        let f = &c.st.fetcher;
        let t = f
            .task(n)
            .filter(|t| admin || t.owner.user == me.as_str())
            .ok_or(ApiError::NotFound)?;
        if c.ctx.via == Via::Token {
            let vp = VPath::parse(&t.dir).map_err(|_| ApiError::NotFound)?;
            c.ctx
                .snap
                .vfs
                .resolve(&vp, &c.ctx.id, Perms::WRITE)
                .map_err(|e| ApiError::from_vfs(e, true))?;
        }
        match a.action.as_str() {
            "pause" if !f.pause(n) => return Err(conflict("this download is not running")),
            "resume" if !f.resume(n) => return Err(conflict("this download is not paused")),
            "remove" => {
                f.remove(n).await;
            }
            "limit-down" => {
                let n = a.value.as_u64().ok_or(BAD_VALUE)?;
                if !f.limit(t.id, Some(n).filter(|n| *n > 0)) {
                    return Err(conflict("this download is finished"));
                }
            }
            "pause" | "resume" => {}
            _ => return Err(ApiError::BadRequest("unknown action")),
        }
        Ok(StatusCode::NO_CONTENT.into_response())
    };
    reply(run.await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn actions_are_read_strictly() {
        let c = |a: &str, v| change(a, &v);
        assert_eq!(
            c("limit-down", json!(1024)).unwrap(),
            Some(Change::DownLimit(1024))
        );
        assert_eq!(
            c("limit-ratio", json!(null)).unwrap(),
            Some(Change::RatioLimit(None))
        );
        assert_eq!(
            c("file-priority", json!({"files": [0, 3], "priority": 0})).unwrap(),
            Some(Change::FilePriority(vec![0, 3], 0))
        );
        assert_eq!(c("format-disk", json!(null)).unwrap(), None);
        for (a, v) in [
            ("limit-up", json!(-1)),
            ("limit-ratio", json!("two")),
            ("file-priority", json!({"files": [], "priority": 1})),
            ("file-priority", json!({"files": [1], "priority": 3})),
            ("rename", json!(" ")),
            ("tag", json!("a,fileparty:al")),
            ("untag", json!("fileparty")),
        ] {
            assert!(c(a, v.clone()).is_err(), "{a} {v}");
        }
        assert!(c("tag", json!("filepartying")).is_ok());
    }

    #[test]
    fn a_tracker_shows_its_host_only() {
        assert_eq!(
            host("https://t.example.org:443/KEY/announce"),
            "t.example.org"
        );
        assert_eq!(host("udp://user:pw@t.example.org"), "t.example.org");
        assert_eq!(host(""), "");
    }
}

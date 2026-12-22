//! fp-http: the axum router and the per-request view of the current config snapshot.
//!
//! copyparty's API is one URL space (`/<vpath>`) dispatched on method + query flags (`?ls`,
//! `?tree`, `?dl`, …), so most requests go through [`dispatch`] rather than axum routes.

mod access;
mod admin;
mod archive;
mod cache304;
mod compress;
mod cors;
mod ctx;
mod dav;
mod diag;
mod diskfree;
mod dispatch;
pub mod downloads;
mod embeds;
mod error;
pub mod fetch;
mod file;
mod fsops;
mod listing;
mod ls_text;
pub mod metrics;
mod pages;
pub mod pregen;
mod run;
mod search;
mod share_visit;
mod shares;
pub mod spa;
mod strikes;
mod tail;
mod thumb;
mod tokens;
mod upload;
mod wopi;
mod write;

use std::sync::Arc;

use arc_swap::ArcSwap;
use axum::{Router, routing::get};

pub use crate::ctx::Ctx;
pub use crate::error::ApiError;
use fp_auth::{AuthState, Authenticator};
use fp_config::Config;
use fp_vfs::Vfs;

/// Everything derived from one config load. Immutable; a reload builds a new one and swaps it
/// in, so a request sees one consistent config from start to end.
pub struct Snapshot {
    pub config: Config,
    pub vfs: Vfs,
    pub auth: Authenticator,
}

#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    #[error(transparent)]
    Accounts(#[from] fp_auth::password::SetupError),
}

impl Snapshot {
    /// Blocking (hashes plain-text config passwords).
    pub fn build(config: Config, state: Arc<AuthState>) -> Result<Snapshot, SnapshotError> {
        let vfs = Vfs::new(&config);
        let auth = Authenticator::new(&config, state)?;
        Ok(Snapshot { config, vfs, auth })
    }
}

/// Shared by every handler.
#[derive(Clone)]
pub struct AppState {
    pub snap: Arc<ArcSwap<Snapshot>>,
    /// The background file indexer (outlives snapshots, like the auth state). `None` in tests
    /// that do not index.
    pub indexer: Option<fp_db::Indexer>,
    /// Unfinished uploads (outlive snapshots too).
    pub up2k: fp_up2k::Up2k,
    /// The live share table (every snapshot's VFS uses this one) and its database.
    pub shares: Arc<fp_vfs::Shares>,
    pub share_db: Option<Arc<fp_db::shares::ShareDb>>,
    /// The thumbnailer; `None` = no thumbnails (every `?th` answers "none").
    pub thumbs: Option<Arc<fp_thumb::Thumber>>,
    /// WebDAV and WOPI locks (in memory; they do not survive a restart).
    pub locks: Arc<fp_dav::LockTable>,
    /// The WOPI host (office editing); `None` when `wopi` is off.
    pub wopi: Option<Arc<wopi::WopiState>>,
    /// The Downloads page (`fetch`); `None` when it is off.
    pub fetch: Option<Arc<fetch::FetchState>>,
    /// Downloads in flight (the control panel's list); outlives snapshots.
    pub downloads: Arc<downloads::Downloads>,
    /// Uptime, requests and connections for `/.cpr/metrics` (outlive snapshots).
    pub counters: Arc<metrics::Counters>,
}

impl AppState {
    pub fn new(s: Snapshot) -> AppState {
        let shares = s.vfs.shares().clone();
        AppState {
            snap: Arc::new(ArcSwap::from_pointee(s)),
            indexer: None,
            up2k: fp_up2k::Up2k::new(),
            shares,
            share_db: None,
            thumbs: None,
            locks: Arc::new(fp_dav::LockTable::new()),
            wopi: None,
            fetch: None,
            downloads: Arc::default(),
            counters: Arc::default(),
        }
    }

    /// Turn on the WOPI host with this session store and discovery fetcher.
    pub fn with_wopi(
        mut self,
        sessions: fp_wopi::SessionDb,
        fetcher: fp_wopi::Fetcher,
    ) -> AppState {
        self.wopi = Some(Arc::new(wopi::WopiState { sessions, fetcher }));
        self
    }

    /// Keep shares in this database, loading the ones it has.
    pub fn with_share_db(
        mut self,
        db: fp_db::shares::ShareDb,
    ) -> Result<AppState, fp_db::shares::ShareDbError> {
        for s in db.load()? {
            self.shares.put(s);
        }
        self.share_db = Some(Arc::new(db));
        Ok(self)
    }

    /// Pause the indexer while the filesystem is being changed (see `fp_db::Indexer::busy`).
    pub fn busy(&self) -> Option<fp_db::BusyGuard> {
        self.indexer.as_ref().map(|i| i.busy())
    }

    pub fn with_thumbs(mut self, t: fp_thumb::Thumber) -> AppState {
        self.thumbs = Some(Arc::new(t));
        self
    }

    pub fn with_indexer(mut self, ix: fp_db::Indexer) -> AppState {
        self.indexer = Some(ix);
        self
    }

    /// Periodic chores, on the runtime: every 10 minutes, abandoned uploads expire (`snap-drop`
    /// of the current config) and long-expired shares are deleted (`shr-rt`); every `th-clean`,
    /// thumbnails unused for `th-maxage` are deleted; volumes with `th_pregen` get their
    /// thumbnails made once (pregen.rs). Call once, from inside the runtime.
    pub fn start_housekeeping(&self) {
        self.start_thumb_cleaner();
        self.start_pregen();
        self.start_lifetime_sweeper();
        let st = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(600));
            loop {
                tick.tick().await; // the first tick is immediate: leftovers from before a restart
                let st = st.clone();
                let r = tokio::task::spawn_blocking(move || {
                    let snap = st.snap.load_full();
                    // These move/remove files; a scan that starts between the disk change and
                    // its row update would re-insert ghosts (scan freshness only watches this).
                    let _busy = st.busy();
                    st.up2k.expire(&snap.vfs, snap.config.global.snap_drop);
                    shares::prune(&st, snap.config.global.share_revive);
                    let n = snap.auth.sweep_sessions();
                    if n > 0 {
                        tracing::info!("login sessions: {n} expired");
                    }
                    // Both keyed by client /64 and by token expiry: without a sweep they only
                    // shrink when the same IP returns (bans) or when a user hits the cap.
                    snap.auth.state().bans.sweep();
                    let t = snap.auth.state().tokens.purge_expired();
                    if t > 0 {
                        tracing::info!("api tokens: {t} expired");
                    }
                })
                .await;
                if let Err(e) = r {
                    tracing::error!("housekeeping failed: {e}");
                }
            }
        });
    }
}

impl AppState {
    /// Volumes with a `lifetime`: delete the uploads whose time is up. Sweeps when the next one
    /// is due (from the index, or noted by an upload that asked for its own lifetime: checked
    /// every 5 seconds without touching the index), and at least every 10 minutes (a config
    /// reload may add a volume or shorten its lifetime).
    fn start_lifetime_sweeper(&self) {
        let st = self.clone();
        tokio::spawn(async move {
            let mut due = 0i64; // sweep now: leftovers from before a restart
            loop {
                let now = fp_up2k::now();
                let hint = st.up2k.life_due();
                if now >= due || hint.is_some_and(|h| now >= h) {
                    let st2 = st.clone();
                    let r = tokio::task::spawn_blocking(move || {
                        let snap = st2.snap.load_full();
                        let _busy = st2.busy();
                        st2.up2k.graduate(&snap.vfs).1
                    })
                    .await;
                    st.up2k.life_swept(now);
                    let next = r.unwrap_or_else(|e| {
                        tracing::error!("lifetime sweep failed: {e}");
                        None
                    });
                    due = next.map_or(now + 600, |t| t.clamp(now + 5, now + 600));
                }
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        });
    }

    /// Every `th-clean`: thumbnails unused for `th-maxage` and transcodes unused for
    /// `ac-maxage` are deleted (each `None` = that cache is kept).
    fn start_thumb_cleaner(&self) {
        let snap = self.snap.load();
        let (Some(_), Some(every)) = (&self.thumbs, snap.config.global.thumbs.clean) else {
            return;
        };
        let st = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            loop {
                tick.tick().await;
                let st = st.clone();
                let r = tokio::task::spawn_blocking(move || {
                    use fp_thumb::Cache;
                    let snap = st.snap.load_full();
                    let g = &snap.config.global;
                    let mut hists: Vec<std::path::PathBuf> =
                        snap.vfs.volumes().map(|v| v.hist.clone()).collect();
                    hists.sort();
                    hists.dedup();
                    for (cache, max_age, what) in [
                        (Cache::Thumbs, g.thumbs.max_age, "thumbnails"),
                        (Cache::Audio, g.acode.max_age, "transcodes"),
                    ] {
                        let Some(max_age) = max_age else { continue };
                        let n = fp_thumb::Thumber::clean(&hists, cache, max_age);
                        if n > 0 {
                            tracing::info!("{what}: deleted {n} unused for {max_age:?}");
                        }
                    }
                })
                .await;
                if let Err(e) = r {
                    tracing::error!("thumbnail cleaner failed: {e}");
                }
            }
        });
    }
}

/// The router. Serve it with `into_make_service_with_connect_info::<SocketAddr>()`: the peer
/// address decides whether proxy and IdP headers are trusted.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/.cpr/health", get(|| async { "ok\n" }))
        .route("/.cpr/metrics", get(metrics::handler))
        // auth_request targets answer any method: nginx's subrequest keeps the request's
        // (token uploads PUT/POST, the editor POSTs forms); a 405 there is a 500 to the client
        .route("/.cpr/auth", axum::routing::any(tokens::gate))
        .route("/.cpr/wopi-gate", axum::routing::any(wopi::gate))
        .route("/.cpr/wopi-enter", axum::routing::post(wopi::enter))
        .route("/.cpr/tokens", get(tokens::list).post(tokens::create))
        .route("/.cpr/tokens/{id}", axum::routing::delete(tokens::revoke))
        .route("/.cpr/fetch", get(fetch::list).post(fetch::add))
        .route("/.cpr/fetch/check", axum::routing::post(fetch::check))
        .route(
            "/.cpr/fetch/{id}",
            get(fetch::details).post(fetch::act),
        )
        .route(
            "/.cpr/{*path}",
            get(|axum::extract::Path(p): axum::extract::Path<String>, h: axum::http::HeaderMap| async move {
                match p.strip_prefix("ui/") {
                    Some(rest) => spa::asset(rest, &h, false),
                    None => axum::response::IntoResponse::into_response(axum::http::StatusCode::NOT_FOUND),
                }
            }),
        )
        .route(
            "/.cpr/th-src/{token}/{name}",
            get(
                |axum::extract::State(st): axum::extract::State<AppState>,
                 axum::extract::Path((token, _)): axum::extract::Path<(String, String)>| async move {
                    thumb::handout(st.thumbs.clone(), &token).await
                },
            ),
        )
        .fallback(dispatch::dispatch)
        .layer(compress::layer())
        .layer(axum::middleware::from_fn_with_state(state.clone(), cache304::layer))
        .layer(axum::middleware::from_fn_with_state(state.clone(), metrics::count))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    #[test]
    fn router_builds() {
        let cfg = fp_config::Config::from_str("t", "[global]\n  e2ds\n").unwrap();
        let st = fp_auth::AuthState::new(&cfg);
        let _ = super::router(super::AppState::new(
            super::Snapshot::build(cfg, st).unwrap(),
        ));
    }
}

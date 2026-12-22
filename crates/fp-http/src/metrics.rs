//! `GET /.cpr/metrics`: OpenMetrics (Prometheus) for monitoring, with `--stats` (upstream's
//! `metrics.py`, same metric names so an existing dashboard keeps working).
//!
//! Who may read it: admins of any volume and the `stats-u` accounts; everyone else gets 403, and
//! so does everyone while `--stats` is off. What it reports:
//! - always: uptime, boot time, connections open, requests served (a counter), downloads in
//!   flight, bans active and given;
//! - per volume, unless switched off: disk size and free space (`nos-hdd`; the filesystem holding
//!   the volume's root), files and bytes from the index (`nos-vol`; volumes with an index only),
//!   unfinished uploads (`nos-unf`).
//!
//! Upstream's indexer-state (`nos-vst`) and duplicate-file (`nos-dup`) groups are not reported.
//! Requests are counted by a router layer ([`count`]); connections are the connection slots in
//! use ([`Counters::set_slots`], given by the server loop).

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderValue, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::net::SocketAddr;

use crate::{ApiError, AppState, ctx::Ctx};

/// Server-wide counters (outlive config reloads).
pub struct Counters {
    t0: Instant,
    boot: u64,
    requests: AtomicU64,
    /// The connection slots (`nc`) and their number: in use = number − free.
    slots: OnceLock<(Arc<tokio::sync::Semaphore>, usize)>,
}

impl Counters {
    /// Time since the server started.
    pub(crate) fn uptime(&self) -> std::time::Duration {
        self.t0.elapsed()
    }
}

impl Default for Counters {
    fn default() -> Counters {
        Counters {
            t0: Instant::now(),
            boot: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            requests: AtomicU64::new(0),
            slots: OnceLock::new(),
        }
    }
}

impl Counters {
    /// The server loop's connection slots, so the open connections can be reported.
    pub fn set_slots(&self, slots: Arc<tokio::sync::Semaphore>, max: usize) {
        let _ = self.slots.set((slots, max));
    }

    fn connections(&self) -> Option<usize> {
        let (s, max) = self.slots.get()?;
        Some(max.saturating_sub(s.available_permits()))
    }
}

/// The router layer that counts requests (all of them, as upstream's `nreq`).
pub async fn count(State(st): State<AppState>, req: Request, next: Next) -> Response {
    st.counters.requests.fetch_add(1, Ordering::Relaxed);
    next.run(req).await
}

pub async fn handler(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request<Body>,
) -> Response {
    let snap = st.snap.load_full();
    let (parts, _) = req.into_parts();
    let ctx = match Ctx::build(snap, &parts, peer).await {
        Ok(c) => c,
        Err((e, json)) => return e.into_response_for(json),
    };
    match render(&st, &ctx).await {
        Ok(text) => {
            let mut r = text.into_response();
            r.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static(
                    "application/openmetrics-text; version=1.0.0; charset=utf-8",
                ),
            );
            r
        }
        Err(e) => e.into_response_for(false),
    }
}

/// One metric family at a time, in OpenMetrics' text form.
struct Out(String);

impl Out {
    fn head(&mut self, name: &str, kind: &str, unit: Option<&str>, help: &str) {
        let _ = writeln!(self.0, "# TYPE {name} {kind}");
        if let Some(u) = unit {
            let _ = writeln!(self.0, "# UNIT {name} {u}");
        }
        let _ = writeln!(self.0, "# HELP {name} {help}");
    }
    fn gauge(&mut self, name: &str, unit: Option<&str>, help: &str, v: impl std::fmt::Display) {
        self.head(name, "gauge", unit, help);
        let _ = writeln!(self.0, "{name} {v}");
    }
    fn counter(&mut self, name: &str, help: &str, created: u64, v: u64) {
        self.head(name, "counter", None, help);
        let _ = writeln!(self.0, "{name}_created {created}\n{name}_total {v}");
    }
    fn sample(&mut self, name: &str, vol: &str, v: u64) {
        let _ = writeln!(self.0, "{name}{{vol=\"{}\"}} {v}", label(vol));
    }
}

/// A label value: backslash, quote and newline escaped (OpenMetrics).
fn label(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

async fn render(st: &AppState, ctx: &Ctx) -> Result<String, ApiError> {
    let cfg = &ctx.snap.config.global.stats;
    let allowed = ctx.is_admin_somewhere()
        || ctx.id.user.as_ref().is_some_and(|u| {
            cfg.users
                .iter()
                .any(|a| a.as_str().eq_ignore_ascii_case(u.as_str()))
        });
    // the same refusal whether it is off or not allowed: nothing to learn from probing it
    if !cfg.on || !allowed {
        return Err(ApiError::Forbidden);
    }
    let c = &st.counters;
    let mut o = Out(String::new());
    o.gauge(
        "cpp_uptime_seconds",
        Some("seconds"),
        "time since last copyparty restart",
        c.t0.elapsed().as_secs_f64().round(),
    );
    o.gauge(
        "cpp_boot_unixtime_seconds",
        Some("seconds"),
        "unixtime of last copyparty restart",
        c.boot,
    );
    o.gauge(
        "cpp_active_dl",
        None,
        "number of active downloads (files over 4 MiB, and archives: as the control panel lists them)",
        st.downloads.count(),
    );
    if let Some(n) = c.connections() {
        o.gauge(
            "cpp_http_conns",
            None,
            "number of open http(s) client connections",
            n,
        );
    }
    o.counter(
        "cpp_http_reqs",
        "number of http(s) requests handled",
        c.boot,
        c.requests.load(Ordering::Relaxed),
    );
    let bans = &ctx.snap.auth.state().bans;
    o.gauge(
        "cpp_active_bans",
        None,
        "number of currently banned IPs",
        bans.active(),
    );
    o.counter(
        "cpp_total_bans",
        "number of IPs banned since last restart",
        c.boot,
        bans.total(),
    );

    let vols: Vec<_> = ctx.snap.vfs.volumes().cloned().collect();
    let (no_disk, no_vol, no_unf) = (cfg.no_disk, cfg.no_vol, cfg.no_unfinished);
    // filesystem and index reads block: off the async threads
    let unfinished = if no_unf {
        Vec::new()
    } else {
        st.up2k.unfinished()
    };
    let per_vol = tokio::task::spawn_blocking(move || {
        vols.iter()
            .map(|v| {
                let disk = (!no_disk).then(|| disk_of(&v.root)).flatten();
                let idx = (!no_vol && v.flags.index)
                    .then(|| {
                        let c = fp_db::read_pool::checkout(&fp_db::vol_db_path(v))?;
                        fp_db::root_totals(&c).ok().flatten()
                    })
                    .flatten();
                (v.vpath.as_str().to_owned(), v.root.clone(), disk, idx)
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|_| ApiError::Busy)?;
    let vname = |vp: &str| format!("/{}", vp.trim_matches('/'));

    if !no_disk {
        o.head(
            "cpp_disk_size_bytes",
            "gauge",
            Some("bytes"),
            "total HDD size of volume",
        );
        for (vp, _, d, _) in &per_vol {
            if let Some((_, total)) = d {
                o.sample("cpp_disk_size_bytes", &vname(vp), *total);
            }
        }
        o.head(
            "cpp_disk_free_bytes",
            "gauge",
            Some("bytes"),
            "free HDD space in volume",
        );
        for (vp, _, d, _) in &per_vol {
            if let Some((free, _)) = d {
                o.sample("cpp_disk_free_bytes", &vname(vp), *free);
            }
        }
    }
    if !no_vol {
        let (mut tb, mut tf) = (0, 0);
        o.head(
            "cpp_vol_bytes",
            "gauge",
            Some("bytes"),
            "num bytes of data in volume",
        );
        for (vp, _, _, i) in &per_vol {
            if let Some((bytes, _)) = i {
                o.sample("cpp_vol_bytes", &vname(vp), *bytes);
                tb += bytes;
            }
        }
        o.sample("cpp_vol_bytes", "total", tb);
        o.head("cpp_vol_files", "gauge", None, "num files in volume");
        for (vp, _, _, i) in &per_vol {
            if let Some((_, files)) = i {
                o.sample("cpp_vol_files", &vname(vp), *files);
                tf += files;
            }
        }
        o.sample("cpp_vol_files", "total", tf);
    }
    if !no_unf {
        let (mut tb, mut tf) = (0, 0);
        let per: Vec<(String, u64, u64)> = per_vol
            .iter()
            .map(|(vp, root, _, _)| {
                let mine = unfinished.iter().filter(|u| &u.root == root);
                let (n, b) = mine.fold((0u64, 0u64), |(n, b), u| (n + 1, b + u.size));
                (vname(vp), b, n)
            })
            .collect();
        o.head(
            "cpp_unf_bytes",
            "gauge",
            Some("bytes"),
            "incoming/unfinished uploads (num bytes)",
        );
        for (v, b, _) in &per {
            o.sample("cpp_unf_bytes", v, *b);
            tb += b;
        }
        o.sample("cpp_unf_bytes", "total", tb);
        o.head(
            "cpp_unf_files",
            "gauge",
            None,
            "incoming/unfinished uploads (num files)",
        );
        for (v, _, n) in &per {
            o.sample("cpp_unf_files", v, *n);
            tf += n;
        }
        o.sample("cpp_unf_files", "total", tf);
    }
    o.0.push_str("# EOF\n");
    Ok(o.0)
}

/// `(free, total)` bytes of the filesystem holding `root`.
fn disk_of(root: &std::path::Path) -> Option<(u64, u64)> {
    let s = rustix::fs::statvfs(root).ok()?;
    let total = s.f_blocks * s.f_frsize;
    (total > 0).then_some((s.f_bavail * s.f_frsize, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_escapes() {
        assert_eq!(label("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }

    #[test]
    fn families_are_well_formed() {
        let mut o = Out(String::new());
        o.gauge("cpp_x", Some("seconds"), "help", 3);
        o.counter("cpp_y", "help", 10, 7);
        assert_eq!(
            o.0,
            "# TYPE cpp_x gauge\n# UNIT cpp_x seconds\n# HELP cpp_x help\ncpp_x 3\n\
             # TYPE cpp_y counter\n# HELP cpp_y help\ncpp_y_created 10\ncpp_y_total 7\n"
        );
    }
}

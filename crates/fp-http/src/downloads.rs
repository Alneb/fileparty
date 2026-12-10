//! Downloads in flight, for the control panel's "active downloads" table and `/?dls` (upstream's
//! `hsrv.dli`/`dls` + `get_dls`).
//!
//! What is tracked (as upstream): single files over 4 MiB, and every zip/tar. A download is
//! registered when its response is built and removed when hyper drops the body (finished, or the
//! client went away), so the table can never keep a stale row: the registry entry lives exactly
//! as long as the body stream, enforced by [`Guard`]'s `Drop`.
//!
//! Who sees what is decided per *viewer*, at view time, against the current VFS (a reload that
//! takes access away hides the path at once):
//! - the path, if the viewer may READ it (dot segments included, via `resolve`); a path in share
//!   space additionally only for the share's owner, an admin of the source volume, or the
//!   downloader's own IP (upstream: owner / admin / same IP);
//! - who downloads (user, connection), only to admins of the volume;
//! - whether the table is shown at all: `dl-list` (0 nobody, 1 admins, 2 everyone; default 2).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::Response;
use fp_config::VPath;
use fp_vfs::Perms;
use futures_util::StreamExt;

use crate::ctx::Ctx;

/// Single files at or below this are not listed (upstream: `upper - lower > 0x400000`).
pub const MIN_TRACKED: u64 = 4 * 1024 * 1024;

/// What a caller is sending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    /// A file (or range of one); its size is taken from the response's `Content-Length`.
    File,
    Archive {
        ext: &'static str,
    },
}

/// What a tracked download is: a file knows its byte count, an archive does not.
#[derive(Debug, Clone, Copy)]
enum Sent {
    File { size: u64 },
    Archive { ext: &'static str },
}

struct Dl {
    /// Monotonic per process; upstream uses `ip:port`, which we do not have per request.
    id: u64,
    /// The request path (volume or share space).
    vpath: VPath,
    what: Sent,
    /// The volume serving it (admins of it see who downloads).
    vol: VPath,
    user: Option<String>,
    ip: IpAddr,
    t0: f64,
    sent: AtomicU64,
    /// Last write, unix time in milliseconds.
    last_ms: AtomicU64,
}

#[derive(Default)]
pub struct Downloads {
    next: AtomicU64,
    live: Mutex<HashMap<u64, Arc<Dl>>>,
}

/// Unregisters its download when the body (which owns it) is dropped.
struct Guard {
    reg: Arc<Downloads>,
    dl: Arc<Dl>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.reg.lock().remove(&self.dl.id);
    }
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// One row as a given viewer may see it (`/?dls` JSON keys, as upstream).
#[derive(Debug, serde::Serialize)]
pub struct Row {
    pub t0: f64,
    pub t1: f64,
    pub sent: u64,
    /// 0 = unknown (archives), as upstream.
    pub size: u64,
    /// Empty = hidden from this viewer.
    pub path: String,
    /// Empty = hidden (non-admins).
    pub conn: String,
    pub uname: String,
}

impl Downloads {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Arc<Dl>>> {
        // a panic while holding this lock cannot leave the map inconsistent (single insert/remove)
        self.live.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Register `resp`'s body as a download of `vpath` (served by volume `vol`) if it is one
    /// worth listing: a 200/206 file body over [`MIN_TRACKED`], or any archive. Anything else
    /// (304, errors, small files) is returned untouched; callers do not track HEAD replies.
    pub fn track(self: &Arc<Self>, ctx: &Ctx, vol: &VPath, what: What, resp: Response) -> Response {
        if !matches!(resp.status(), StatusCode::OK | StatusCode::PARTIAL_CONTENT) {
            return resp;
        }
        let what = match what {
            What::File => {
                // the length actually sent (a range is smaller than the file)
                let len = resp
                    .headers()
                    .get(header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                    .unwrap_or(0);
                if len <= MIN_TRACKED {
                    return resp;
                }
                Sent::File { size: len }
            }
            What::Archive { ext } => Sent::Archive { ext },
        };
        let t0 = now();
        let dl = Arc::new(Dl {
            id: self.next.fetch_add(1, Ordering::Relaxed),
            vpath: ctx.vpath.clone(),
            what,
            vol: vol.clone(),
            user: ctx.id.user.as_ref().map(|u| u.as_str().to_owned()),
            ip: ctx.client_ip,
            t0,
            sent: AtomicU64::new(0),
            last_ms: AtomicU64::new((t0 * 1000.0) as u64),
        });
        self.lock().insert(dl.id, dl.clone());
        let guard = Guard {
            reg: self.clone(),
            dl,
        };
        let (parts, body) = resp.into_parts();
        let stream = body.into_data_stream().map(move |chunk| {
            if let Ok(b) = &chunk {
                let d = &guard.dl;
                d.sent.fetch_add(b.len() as u64, Ordering::Relaxed);
                d.last_ms.store((now() * 1000.0) as u64, Ordering::Relaxed);
            }
            chunk
        });
        Response::from_parts(parts, Body::from_stream(stream))
    }

    /// Downloads in flight (`cpp_active_dl`).
    pub fn count(&self) -> usize {
        self.live.lock().unwrap().len()
    }

    /// The table as `ctx`'s viewer may see it; `None` when `dl-list` hides it from them.
    pub fn visible(&self, ctx: &Ctx) -> Option<Vec<Row>> {
        let vfs = &ctx.snap.vfs;
        let is_admin_somewhere = || ctx.is_admin_somewhere();
        match ctx.snap.config.global.stock.dl_list {
            fp_config::DlList::Nobody => return None,
            fp_config::DlList::Admins if !is_admin_somewhere() => return None,
            _ => {}
        }
        let me = ctx.id.user.as_ref().map(|u| u.as_str());
        let mut dls: Vec<Arc<Dl>> = self.lock().values().cloned().collect();
        dls.sort_by_key(|d| d.id);
        let rows = dls
            .into_iter()
            .map(|d| {
                let admin = vfs
                    .volumes()
                    .find(|v| v.vpath == d.vol)
                    .is_some_and(|v| v.perms(&ctx.id).contains(Perms::ADMIN));
                let readable = vfs.resolve(&d.vpath, &ctx.id, Perms::READ).is_ok();
                let shown = readable
                    && match vfs.share_part(&d.vpath) {
                        None => true,
                        Some((key, _)) => {
                            admin
                                || d.ip == ctx.client_ip
                                || vfs
                                    .shares()
                                    .get(key)
                                    .is_some_and(|s| Some(s.owner.as_str()) == me)
                        }
                    };
                let path = match (shown, d.what) {
                    (false, _) => String::new(),
                    (true, Sent::File { .. }) => d.vpath.as_str().to_owned(),
                    (true, Sent::Archive { ext }) => format!("{} :{ext}", d.vpath.as_str()),
                };
                let (conn, uname) = if admin {
                    (
                        format!("{}#{}", d.ip, d.id),
                        d.user.clone().unwrap_or_else(|| "*".into()),
                    )
                } else {
                    (String::new(), String::new())
                };
                Row {
                    t0: d.t0,
                    t1: d.last_ms.load(Ordering::Relaxed) as f64 / 1000.0,
                    sent: d.sent.load(Ordering::Relaxed),
                    size: match d.what {
                        Sent::File { size } => size,
                        Sent::Archive { .. } => 0,
                    },
                    path,
                    conn,
                    uname,
                }
            })
            .collect();
        Some(rows)
    }
}

/// Upstream's `humansize(sz, terse=True)`: four significant characters and a one-letter unit.
pub fn humansize(sz: f64) -> String {
    const UNITS: [&str; 6] = ["B", "K", "M", "G", "T", "P"];
    let (mut v, mut i) = (sz, 0);
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    // python's str(float) then [:4]: "1.0" for 1, "12.5" for 12.5, "1023" for 1023.9
    let s = if v.fract() == 0.0 {
        format!("{v:.1}")
    } else {
        format!("{v}")
    };
    let s: String = s.chars().take(4).collect();
    format!("{}{}", s.trim_end_matches('.'), UNITS[i])
}

/// Upstream's `s2hms(s, optional_h=True)`.
pub fn s2hms(s: f64) -> String {
    let s = s.max(0.0) as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h == 0 {
        format!("{m}:{s:02}")
    } else {
        format!("{h}:{m:02}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_like_upstream() {
        // values computed with copyparty 1.20.26's util.humansize/s2hms
        assert_eq!(humansize(0.0), "0.0B");
        assert_eq!(humansize(1023.0), "1023B");
        assert_eq!(humansize(1024.0), "1.0K");
        assert_eq!(humansize(5.5 * 1024.0 * 1024.0), "5.5M");
        assert_eq!(humansize(123_456_789.0), "117M");
        assert_eq!(s2hms(59.9), "0:59");
        assert_eq!(s2hms(3725.0), "1:02:05");
    }
}

//! `?tail`: stream a file that is still growing (a log), like `tail -f` (upstream `tx_tail`).
//!
//! `?tail` = from the start, `?tail=N` = from byte N, `?tail=-N` = the last N bytes. The
//! reply has no length; new bytes are sent as they appear (checked every 0.2 s). While the file
//! is idle, a NUL byte every 3 s keeps proxies from dropping the connection (as upstream; a
//! client that minds can strip them). Every second of idleness the path is looked at again: a
//! file replaced under the same name (log rotation) is reopened and followed from the same
//! offset, a file that shrank (truncated) is sent again from the start (or from N before its end,
//! for `?tail=-N`), with a notice line; a file gone for 4 checks ends the stream.
//!
//! Who may: `tail_who` (default: signed-in users with read access; `notail` = nobody). At most
//! [`MAX_TAILS`] at once, server-wide (upstream refuses a new tail past `--tail-cmax` downloads).
//!
//! The follower is a plain thread (std file reads, short sleeps) feeding a small channel; it
//! ends when the client goes away (the channel closes), on a read error, or when the file is gone.

use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use fp_config::TailWho;
use fp_vfs::{OpenMode, Perms, Resolved};

use crate::ctx::Ctx;
use crate::error::ApiError;

/// Concurrent tails, server-wide (upstream `--tail-cmax` default 64).
pub const MAX_TAILS: usize = 64;
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

const RATE: Duration = Duration::from_millis(200);
const KEEPALIVE: Duration = Duration::from_secs(3);
const RECHECK: Duration = Duration::from_secs(1);

/// Where to start, from the `?tail` value: non-numeric = 0, as upstream.
fn start_offset(v: &str) -> i64 {
    v.trim().parse().unwrap_or(0)
}

/// The `tail_who` check, then read access.
fn allowed(ctx: &Ctx, r: &Resolved) -> Result<(), ApiError> {
    let refuse = |m: &'static str| Err(ApiError::BadRequest(m));
    match r.vol.flags.tail_who {
        TailWho::Nobody => return refuse("tail is disabled in server config"),
        TailWho::Admins if !r.perms.contains(Perms::ADMIN) => {
            return refuse("tail is admin-only on this server");
        }
        TailWho::SignedIn if !ctx.signed_in() => {
            return refuse("you must be authenticated to use ?tail on this server");
        }
        _ => {}
    }
    if !r.perms.contains(Perms::READ) {
        return Err(crate::dispatch::missing(ctx, Perms::READ));
    }
    Ok(())
}

/// Frees a tail slot when the follower ends.
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

pub async fn serve(ctx: &Ctx, r: Resolved, v: &str) -> Result<Response, ApiError> {
    allowed(ctx, &r)?;
    if ACTIVE.fetch_add(1, Ordering::Relaxed) >= MAX_TAILS {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
        return Err(ApiError::Rejected(
            StatusCode::SERVICE_UNAVAILABLE,
            "too many active tails; try again later".into(),
        ));
    }
    let slot = Slot;
    let ofs0 = start_offset(v);
    let r2 = r.clone();
    let (file, meta) = tokio::task::spawn_blocking(move || {
        let f = r2.open(OpenMode::Read)?;
        let m = f.metadata()?;
        Ok::<_, std::io::Error>((f, m))
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(ApiError::from_io)?;
    if meta.is_dir() {
        return Err(ApiError::BadRequest("?tail needs a file, not a folder"));
    }
    let name = r.rem.as_str().rsplit('/').next().unwrap_or("").to_owned();
    let ctype = crate::file::content_type(&name, &r, false);
    tracing::info!(
        from = ofs0,
        "tailing /{}",
        [r.vol.vpath.as_str(), r.rem.as_str()]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("/")
    );

    let (tx, rx) = tokio::sync::mpsc::channel::<Bytes>(16);
    std::thread::Builder::new()
        .name("tail".into())
        .spawn(move || {
            let _slot = slot;
            follow(r, file, meta, ofs0, &tx);
        })
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let body = Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|b| (Ok::<_, std::io::Error>(b), rx))
    }));
    let mut resp = Response::new(body);
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&ctype).unwrap_or(HeaderValue::from_static("text/plain")),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    // a reverse proxy must not buffer it (nginx honours this)
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(resp)
}

/// The follower loop (a thread): send what is there, then whatever is appended.
fn follow(
    r: Resolved,
    mut f: std::fs::File,
    mut meta: std::fs::Metadata,
    ofs0: i64,
    tx: &tokio::sync::mpsc::Sender<Bytes>,
) {
    let send = |b: Vec<u8>| tx.blocking_send(Bytes::from(b)).is_ok();
    let eof = meta.len() as i64;
    let mut ofs = if ofs0 < 0 {
        (eof + ofs0).max(0)
    } else {
        ofs0.min(eof)
    } as u64;
    if f.seek(SeekFrom::Start(ofs)).is_err() {
        return;
    }
    let mut buf = vec![0u8; 64 << 10];
    let (mut t_ka, mut t_fd) = (Instant::now(), Instant::now());
    let mut gone = 0;
    loop {
        match f.read(&mut buf) {
            Ok(n) if n > 0 => {
                if !send(buf[..n].to_vec()) {
                    return; // the client left
                }
                ofs += n as u64;
                t_ka = Instant::now();
                t_fd = Instant::now();
                continue;
            }
            Ok(_) => {}
            Err(_) => return,
        }
        std::thread::sleep(RATE);
        if tx.is_closed() {
            return;
        }
        if t_ka.elapsed() >= KEEPALIVE {
            t_ka = Instant::now();
            if !send(vec![0]) {
                return;
            }
        }
        if t_fd.elapsed() < RECHECK {
            continue;
        }
        t_fd = Instant::now();
        // the name again: replaced (rotation), truncated, or deleted?
        match r.metadata() {
            Ok(now) => {
                gone = 0;
                let replaced = now.ino() != meta.ino() || now.dev() != meta.dev();
                let shrank = now.len() < ofs;
                if !replaced && !shrank {
                    continue;
                }
                let Ok(f2) = r.open(OpenMode::Read) else {
                    continue;
                };
                f = f2;
                let eof = now.len();
                meta = now;
                if eof < ofs {
                    ofs = if ofs0 < 0 && eof as i64 > -ofs0 {
                        (eof as i64 + ofs0) as u64
                    } else {
                        0
                    };
                    let note = b"\n\n*** file size decreased -- rewinding to the start of the file ***\n\n";
                    if !send(note.to_vec()) {
                        return;
                    }
                }
                if f.seek(SeekFrom::Start(ofs)).is_err() {
                    return;
                }
            }
            Err(_) => {
                gone += 1;
                if gone > 3 {
                    tracing::info!("tail: file deleted, disconnecting");
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn offsets() {
        assert_eq!(super::start_offset(""), 0);
        assert_eq!(super::start_offset("x"), 0);
        assert_eq!(super::start_offset("100"), 100);
        assert_eq!(super::start_offset("-5"), -5);
    }
}

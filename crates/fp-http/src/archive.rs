//! `?zip` / `?tar[=gz]` on folders, `?zls` / `?zget=` on zip files.

use std::io;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use fp_archive::{ArchiveRoot, Format, ZipError};
use fp_vfs::{OpenMode, Perms, Resolved, Walker};
use tokio_util::io::{ReaderStream, SyncIoBridge};

use crate::AppState;
use crate::ctx::Ctx;
use crate::error::ApiError;

/// Run a synchronous writer on the blocking pool and stream what it writes as the body.
/// The pipe is bounded, so a slow client slows the writer instead of filling memory.
fn blocking_body<F>(what: &'static str, f: F) -> Body
where
    F: FnOnce(SyncIoBridge<tokio::io::DuplexStream>) -> io::Result<()> + Send + 'static,
{
    let (r, w) = tokio::io::duplex(256 * 1024);
    let bridge = SyncIoBridge::new(w);
    tokio::task::spawn_blocking(move || {
        if let Err(e) = f(bridge) {
            // Usually the client went away; nothing to answer any more.
            tracing::debug!("{what}: stream ended early: {e}");
        }
    });
    Body::from_stream(ReaderStream::new(r))
}

fn attachment(name: &str) -> Result<HeaderValue, ApiError> {
    HeaderValue::from_str(&crate::listing::attachment_disposition(name))
        .map_err(|_| ApiError::Internal("header".into()))
}

pub fn folder(st: &AppState, ctx: &Arc<Ctx>, fmt: Format) -> Result<Response, ApiError> {
    folder_with(st, ctx, fmt, None)
}

/// `only`: a selection of top-level names (`POST act=zip files=`).
pub fn folder_with(
    st: &AppState,
    ctx: &Arc<Ctx>,
    fmt: Format,
    only: Option<Vec<String>>,
) -> Result<Response, ApiError> {
    let vol = ctx.resolve(Perms::READ)?.vol.vpath.clone();
    let base = if ctx.vpath.is_root() {
        ctx.snap.config.global.name.clone()
    } else {
        ctx.vpath.name().to_owned()
    };
    let fname = format!("{base}.{}", fmt.extension());
    // Upstream's order: `?name=` wins (blank = no top folder), a selection has none, a whole
    // folder goes under its own name.
    let root = match (ctx.query.get("name"), &only) {
        (Some(n), _) => ArchiveRoot::named(n),
        (None, Some(_)) => ArchiveRoot::none(),
        (None, None) => ArchiveRoot::folder(ctx.vpath.name()),
    };
    let c = ctx.clone();
    let body = blocking_body("archive", move |w| {
        let mut walker = Walker::new(&c.snap.vfs, &c.id, c.vpath.clone(), c.query.has("dots"));
        if let Some(only) = only {
            walker = walker.only(only);
        }
        let st = fp_archive::write(fmt, &root, walker, w)?;
        tracing::info!(vpath = %c.vpath, files = st.files, bytes = st.bytes, skipped = st.skipped, "archive sent");
        Ok(())
    });
    let mut resp = body.into_response();
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(fmt.mime()));
    h.insert(header::CONTENT_DISPOSITION, attachment(&fname)?);
    let what = crate::downloads::What::Archive {
        ext: fmt.extension(),
    };
    Ok(st.downloads.track(ctx, &vol, what, resp))
}

fn zip_err(e: ZipError) -> ApiError {
    match e {
        ZipError::NotZip | ZipError::NoEntry => ApiError::NotFound,
        ZipError::TooLarge(_) => ApiError::BadRequest("entry too large for zget"),
        ZipError::Io(e) => ApiError::from_io(e),
    }
}

#[derive(serde::Serialize)]
struct ZEntry {
    #[serde(rename = "fn")]
    name: String,
    sz: u64,
}

/// Blocking.
pub fn zls(r: &Resolved) -> Result<Response, ApiError> {
    let f = r.open(OpenMode::Read).map_err(ApiError::from_io)?;
    let list = fp_archive::zls(f).map_err(zip_err)?;
    let out: Vec<ZEntry> = list
        .into_iter()
        .map(|e| ZEntry {
            name: e.name,
            sz: e.size,
        })
        .collect();
    Ok(axum::Json(out).into_response())
}

pub async fn zget(r: Resolved, inner: String) -> Result<Response, ApiError> {
    let r2 = r.clone();
    let inner2 = inner.clone();
    let size = tokio::task::spawn_blocking(move || {
        let f = r2.open(OpenMode::Read).map_err(ApiError::from_io)?;
        fp_archive::zget_size(f, &inner2).map_err(zip_err)
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))??;

    let ctype = crate::file::content_type(&inner, &r, false);
    let body = blocking_body("zget", move |w| {
        let f = r.open(OpenMode::Read)?;
        fp_archive::zget(f, &inner, w)
            .map(|_| ())
            .map_err(io::Error::other)
    });
    let mut resp = body.into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&ctype).map_err(|_| ApiError::Internal("header".into()))?,
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(resp)
}

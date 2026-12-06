//! up2k over HTTP: the JSON handshake (`POST <folder>` with a JSON body) and chunk POSTs
//! (`POST <folder>` with `X-Up2k-Hash`/`X-Up2k-Wark` and the bytes).
//!
//! Both hold an indexer busy guard from before they touch the disk until their index rows are
//! written, so the scanner pauses instead of racing them. A chunk body is streamed to a writer
//! on the blocking pool through a small channel: memory per POST stays at a few frames, however
//! big the chunk.

use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fp_up2k::{Handshake, Replace, Up2kError, Uploader, Wark};
use fp_vfs::{Perms, Resolved};
use serde::Deserialize;

use crate::AppState;
use crate::ctx::Ctx;
use crate::error::ApiError;

/// Largest handshake body (upstream: 1 MiB; a 512k-chunk list is ~23 MiB, but no file this
/// server would take needs more than 4096 chunks = ~185 KiB).
pub const MAX_HANDSHAKE: usize = 1024 * 1024;

/// Names a folder view embeds (upstream `FN_EMB`). A write-only uploader gets them prefixed
/// `_wo_`, so they cannot put content into the page other people see.
const EMBEDDED: &[&str] = &[
    ".prologue.html",
    ".epilogue.html",
    "readme.md",
    "preadme.md",
];

#[derive(Deserialize)]
struct HandshakeReq {
    name: String,
    size: u64,
    #[serde(default)]
    lmod: Option<serde_json::Value>,
    #[serde(default)]
    hash: Vec<String>,
    #[serde(default)]
    replace: Option<serde_json::Value>,
    /// Seconds to keep the file (upstream up2k.js sends it when the volume has a lifetime).
    #[serde(default)]
    life: Option<serde_json::Value>,
}

impl From<Up2kError> for ApiError {
    fn from(e: Up2kError) -> ApiError {
        match e {
            Up2kError::Invalid(m) => ApiError::Rejected(StatusCode::BAD_REQUEST, m),
            Up2kError::Conflict(m) => ApiError::Rejected(StatusCode::CONFLICT, m),
            Up2kError::Later(m) => ApiError::RetryLater(m),
            Up2kError::TooMany(m) => ApiError::Rejected(StatusCode::TOO_MANY_REQUESTS, m),
            Up2kError::Full(m) => ApiError::Rejected(StatusCode::INSUFFICIENT_STORAGE, m),
            Up2kError::Io(e) => ApiError::from_io(e),
            Up2kError::Db(e) => ApiError::Internal(e.to_string()),
        }
    }
}

pub(crate) fn uploader(ctx: &Ctx, folder: &Resolved) -> Uploader {
    Uploader {
        ip: ctx.client_ip.to_string(),
        user: ctx.id.user.as_ref().map(|u| u.as_str().to_owned()),
        may_delete: folder.perms.contains(Perms::DELETE),
        // `?life=` or a `life:` header, as upstream's upload_flags (PUT, bput, handshake)
        life: ctx
            .query
            .get("life")
            .or_else(|| header(ctx, "life"))
            .and_then(life_secs),
    }
}

/// A requested lifetime: whole seconds, above 0 (0 or junk = the volume's own).
fn life_secs(v: &str) -> Option<u64> {
    v.trim().parse::<u64>().ok().filter(|&s| s > 0)
}

/// The folder an upload goes to: the request path, which must not be a file.
fn target(ctx: &Ctx) -> Result<Resolved, ApiError> {
    let folder = ctx.resolve(Perms::WRITE)?;
    if folder.metadata().is_ok_and(|m| !m.is_dir()) {
        return Err(ApiError::BadRequest("uploads go to a folder, not a file"));
    }
    Ok(folder)
}

/// A write-only folder (`w` without `r`) is a drop box: names that would become a served page
/// are stored under `_wo_`, so an uploader cannot control README/.prologue/what readers see.
/// Every write path uses this (the up2k handshake, `PUT`, `bput`, `new_md`).
pub(crate) fn stored_name(folder: &Resolved, name: &str) -> String {
    // A file-selection share lists exactly what it contains; renaming would create a name
    // outside the selection.
    if folder.view.as_ref().is_some_and(|v| v.files.is_some()) {
        return name.to_owned();
    }
    if !folder.perms.contains(Perms::READ) && EMBEDDED.contains(&name.to_lowercase().as_str()) {
        format!("_wo_{name}")
    } else {
        name.to_owned()
    }
}

/// A file-selection share only contains the names it lists. Writes to anything else (creating
/// or replacing) would reach files the recipient cannot even see.
pub(crate) fn check_view(folder: &Resolved, name: &str) -> Result<(), ApiError> {
    if let Some(files) = folder.view.as_ref().and_then(|v| v.files.as_ref())
        && !files.contains(name)
    {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

pub async fn handshake(st: &AppState, ctx: &Arc<Ctx>, body: &[u8]) -> Result<Response, ApiError> {
    let req: HandshakeReq = serde_json::from_slice(body)
        .map_err(|e| ApiError::Invalid(format!("invalid upload handshake: {e}")))?;
    let lmod = req.lmod.as_ref().and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_f64().map(|f| f as i64))
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    });
    let (ctx2, up, _busy) = (ctx.clone(), st.up2k.clone(), st.busy());
    let reply = tokio::task::spawn_blocking(move || -> Result<_, ApiError> {
        let folder = target(&ctx2)?;
        check_view(&folder, &req.name)?;
        let name = stored_name(&folder, &req.name);
        let hs = Handshake {
            name,
            size: req.size,
            lmod,
            hashes: req.hash,
            replace: Replace::from_json(req.replace.as_ref()),
        };
        let mut who = uploader(&ctx2, &folder);
        // the handshake's own `life` field wins over the query / header
        if let Some(v) = &req.life {
            who.life = v
                .as_u64()
                .or_else(|| v.as_f64().map(|f| f as u64))
                .or_else(|| v.as_str().and_then(life_secs))
                .filter(|&s| s > 0);
        }
        Ok(up.handshake(&folder, hs, &who)?)
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))??;
    Ok(Json(reply).into_response())
}

fn header<'a>(ctx: &'a Ctx, k: &str) -> Option<&'a str> {
    ctx.headers.get(k).and_then(|v| v.to_str().ok())
}

pub async fn chunk(st: &AppState, ctx: &Arc<Ctx>, body: Body) -> Result<Response, ApiError> {
    let len: u64 = header(ctx, "content-length")
        .and_then(|v| v.parse().ok())
        .ok_or(ApiError::LengthRequired)?;
    let bad = || ApiError::BadRequest("need hash and wark headers for binary POST");
    let hdr = header(ctx, "x-up2k-hash")
        .and_then(fp_up2k::parse_hash_header)
        .ok_or_else(bad)?;
    let wark = header(ctx, "x-up2k-wark")
        .and_then(Wark::parse)
        .ok_or_else(bad)?;
    let subc = match header(ctx, "x-up2k-subc") {
        None => None,
        Some(v) => Some(
            v.parse::<u64>()
                .map_err(|_| ApiError::BadRequest("bad X-Up2k-Subc"))?,
        ),
    };

    let _busy = st.busy();
    let (ctx2, up) = (ctx.clone(), st.up2k.clone());
    let (folder, lease, file) = tokio::task::spawn_blocking(move || -> Result<_, ApiError> {
        let folder = ctx2.resolve(Perms::WRITE)?;
        let mut lease = up.begin(&folder, &wark, &hdr, subc, len)?;
        let file = lease.file(&folder).map_err(ApiError::from_io)?;
        Ok((folder, lease, file))
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))??;

    crate::write::pipe(body.into_data_stream(), move |frames| {
        lease.write(&folder, &file, frames)
    })
    .await??;
    Ok("thank".into_response())
}

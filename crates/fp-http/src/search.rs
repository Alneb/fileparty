//! `POST ?srch` with `{"q": "<query>", "n": <max hits>}`: search the file index of every volume
//! the caller can read (upstream semantics: the request path does not narrow it; the `path` key
//! does). Reply: `{"hits": [{"ts", "sz", "rp", "tags"}], "tag_order": [...], "trunc": bool}`.
//!
//! Searches run on the blocking pool, at most [`CONCURRENT`] at once, each with a deadline
//! enforced inside SQLite; a caller that cannot get a slot soon gets 429 (the UI says "retry").

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::response::{IntoResponse, Response};
use fp_db::{Query, SearchError};
use fp_vfs::Perms;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::ctx::Ctx;
use crate::error::ApiError;
use crate::listing::quotep;

const CONCURRENT: usize = 2;
const WAIT_FOR_SLOT: Duration = Duration::from_secs(3);
const DEADLINE: Duration = Duration::from_secs(10);
/// Largest accepted request body.
pub const MAX_BODY: usize = 64 * 1024;

static SLOTS: Semaphore = Semaphore::const_new(CONCURRENT);

#[derive(Deserialize)]
pub struct SearchReq {
    #[serde(default)]
    q: String,
    n: Option<usize>,
    /// upstream's search by up2k chunk hashes (the uploader's "search" mode): with `size` and
    /// `hash`, the same fields as a handshake.
    srch: Option<serde_json::Value>,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    hash: Vec<String>,
}

/// What a request searches for.
enum Kind {
    Query(Query, usize),
    /// A wark; `None` for an empty file (its wark is per-name, so nothing else can match).
    Hash(Option<fp_up2k::Wark>),
}

impl Kind {
    fn of(req: &SearchReq) -> Result<Kind, ApiError> {
        if req.srch.is_none() {
            let q = Query::parse(&req.q).map_err(|e| ApiError::Invalid(e.to_string()))?;
            return Ok(Kind::Query(q, req.n.unwrap_or(fp_db::MAX_HITS)));
        }
        if req.hash.is_empty() {
            return Ok(Kind::Hash(None));
        }
        let hashes = req
            .hash
            .iter()
            .map(|h| fp_up2k::ChunkHash::parse(h))
            .collect::<Option<Vec<_>>>()
            .ok_or(ApiError::BadRequest("srch: invalid chunk hash"))?;
        Ok(Kind::Hash(Some(fp_up2k::Wark::from_hashes(
            req.size, &hashes,
        ))))
    }
}

#[derive(Serialize)]
struct WireHit {
    ts: i64,
    sz: u64,
    rp: String,
    tags: std::collections::BTreeMap<String, fp_db::TagValue>,
}

#[derive(Serialize)]
struct Reply {
    hits: Vec<WireHit>,
    tag_order: Vec<String>,
    trunc: bool,
    /// The time limit stopped the search: `hits` is what was found until then.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    partial: bool,
}

pub async fn srch(ctx: &Arc<Ctx>, body: &[u8]) -> Result<Response, ApiError> {
    let req: SearchReq = serde_json::from_slice(body)
        .map_err(|_| ApiError::BadRequest("expected JSON {\"q\": ..., \"n\": ...}"))?;
    let kind = Kind::of(&req)?;
    // somewhere to search (a readable volume, or the readable share the request is in)
    let readable = !ctx
        .snap
        .vfs
        .scopes(&ctx.vpath, &ctx.id, Perms::READ)
        .is_empty();
    if !readable && !ctx.signed_in() {
        return Err(ApiError::Unauthorized);
    }
    let _slot = tokio::time::timeout(WAIT_FOR_SLOT, SLOTS.acquire())
        .await
        .map_err(|_| ApiError::Busy)?
        .map_err(|_| ApiError::Busy)?;
    let c = ctx.clone();
    let t0 = Instant::now();
    let res = tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + DEADLINE;
        match &kind {
            Kind::Query(q, n) => fp_db::search(&c.snap.vfs, &c.id, &c.vpath, q, *n, deadline),
            Kind::Hash(Some(w)) => {
                fp_db::search_hash(&c.snap.vfs, &c.id, &c.vpath, w.as_str(), deadline)
            }
            Kind::Hash(None) => Ok(fp_db::SearchResult::default()),
        }
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(|e| match e {
        SearchError::NotIndexed => ApiError::Unavailable(e.to_string()),
        SearchError::Timeout => ApiError::Unavailable(e.to_string()),
        SearchError::Db(m) => ApiError::Internal(m),
    })?;
    tracing::info!(
        q = if req.srch.is_some() {
            "(by hash)"
        } else {
            req.q.as_str()
        },
        hits = res.hits.len(),
        trunc = res.trunc,
        partial = res.partial,
        ms = t0.elapsed().as_millis() as u64,
        "search"
    );
    let reply = Reply {
        hits: res
            .hits
            .into_iter()
            .map(|h| WireHit {
                ts: h.ts,
                sz: h.sz,
                rp: quotep(&h.vpath),
                tags: h.tags,
            })
            .collect(),
        tag_order: res.tag_order,
        trunc: res.trunc,
        partial: res.partial,
    };
    Ok(Json(reply).into_response())
}

//! WebDAV (RFC 4918, class 1 and 2) on the same URL space: PROPFIND, PROPPATCH, MKCOL, COPY,
//! MOVE, LOCK, UNLOCK, OPTIONS and DELETE. GET/HEAD are the ordinary handlers; PUT is
//! `write::put`, which asks [`put_policy`] here about locks and replacing.
//!
//! Every file operation goes through `resolve()` and up2k like the rest of the server, so
//! permissions, shares, containment and the index behave the same as over the plain API.
//! Protocol pieces (XML, lock table) are in `fp-dav`. Design: docs/WEBDAV.md.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use fp_dav::lock::{self, Depth};
use fp_dav::{Holder, LockError, LockKey, Multistatus, PropFind, Resource, ms, xml};
use fp_up2k::{Existing, Replace, StoreReq};
use fp_vfs::{EntryStat, Node, Perms, Resolved, VPath};

use crate::AppState;
use crate::ctx::Ctx;
use crate::error::ApiError;
use crate::listing::quotep;
use crate::upload::uploader;

/// Request bodies we read for PROPFIND/PROPPATCH/LOCK (upstream: 32–128 KiB).
const MAX_XML: usize = 128 * 1024;
/// The multistatus is sent in pieces of about this size.
const CHUNK: usize = 32 * 1024;

pub const ALLOW: &str =
    "OPTIONS, GET, HEAD, POST, PUT, DELETE, PROPFIND, PROPPATCH, MKCOL, COPY, MOVE, LOCK, UNLOCK";

const XML_CT: &str = "application/xml; charset=utf-8";

use crate::run::blocking_busy as blocking;

async fn xml_body(body: Body) -> Result<String, ApiError> {
    let b = axum::body::to_bytes(body, MAX_XML)
        .await
        .map_err(|_| ApiError::TooLarge)?;
    String::from_utf8(b.to_vec()).map_err(|_| ApiError::BadRequest("XML body is not UTF-8"))
}

fn bad_xml(e: xml::XmlError) -> ApiError {
    ApiError::Invalid(e.to_string())
}

fn xml_reply(status: StatusCode, body: String) -> Response {
    (status, [(header::CONTENT_TYPE, XML_CT)], body).into_response()
}

fn holder(ctx: &Ctx) -> Holder {
    Holder {
        user: ctx.id.user.as_ref().map(|u| u.as_str().to_owned()),
        ip: ctx.client_ip,
    }
}

/// The lock key of a location: its filesystem place, the same through a share or the volume.
pub(crate) fn lock_key(r: &Resolved) -> LockKey {
    LockKey {
        root: r.vol.root.clone(),
        rel: r.rem.as_str().to_owned(),
    }
}

fn submitted(ctx: &Ctx) -> Vec<String> {
    ctx.headers
        .get_all("if")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(lock::if_tokens)
        .collect()
}

fn check_lock(st: &AppState, ctx: &Ctx, r: &Resolved, recursive: bool) -> Result<(), ApiError> {
    st.locks
        .check(&lock_key(r), recursive, &holder(ctx), &submitted(ctx))
        .map_err(lock_err)
}

/// A lock on a collection also locks its membership: adding or removing an internal member needs
/// the lock token, even a depth-0 lock that does not cover the member itself (RFC 4918 §7.4, §9.1).
/// Call this with the *parent* collection of a child being created, deleted, or moved in or out.
/// `check_lock` on the child alone misses a depth-0 lock held on the parent.
fn check_membership(st: &AppState, ctx: &Ctx, parent: &Resolved) -> Result<(), ApiError> {
    st.locks
        .check(&lock_key(parent), false, &holder(ctx), &submitted(ctx))
        .map_err(lock_err)
}

fn lock_err(e: LockError) -> ApiError {
    match e {
        LockError::Locked(href) => ApiError::Locked(href),
        LockError::NoSuchLock => ApiError::Rejected(
            StatusCode::CONFLICT,
            "no lock with that token on this resource".into(),
        ),
        LockError::TooMany => ApiError::Rejected(
            StatusCode::SERVICE_UNAVAILABLE,
            "too many WebDAV locks held; unlock some first".into(),
        ),
    }
}

/// The client's path for a location (absolute, percent-encoded; folders end in `/`).
fn href_of(vpath: &str, is_dir: bool) -> String {
    match (vpath.is_empty(), is_dir) {
        (true, _) => "/".into(),
        (false, true) => format!("/{}/", quotep(vpath)),
        (false, false) => format!("/{}", quotep(vpath)),
    }
}

fn mtime_of(m: &std::fs::Metadata) -> SystemTime {
    m.modified().unwrap_or(UNIX_EPOCH)
}

/// `davauth`: anonymous WebDAV callers are asked to sign in even where anonymous may read.
fn dav_auth_required(ctx: &Ctx) -> bool {
    !ctx.signed_in()
        && matches!(ctx.snap.vfs.lookup(&ctx.vpath), Node::Volume { vol, .. } if vol.flags.dav_auth)
}

pub fn options() -> Response {
    let mut r = StatusCode::OK.into_response();
    let h = r.headers_mut();
    h.insert(header::ALLOW, HeaderValue::from_static(ALLOW));
    h.insert("dav", HeaderValue::from_static("1, 2"));
    h.insert("ms-author-via", HeaderValue::from_static("DAV"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from_static("0"));
    r
}

// ---------------------------------------------------------------- PROPFIND

/// A Depth:1 directory whose children are streamed (not buffered) during serialization.
struct DirStream {
    r: Resolved,
    readable: bool,
    show_dots: bool,
    /// child names that are mount points: skipped in the listing, emitted as `mounts` below
    skip: std::collections::HashSet<String>,
    /// the mount-point children, emitted after the real entries (few, so bounded)
    mounts: Vec<Resource>,
}

/// The plan for a PROPFIND: a small, bounded `lead` (the target, and for the virtual root its
/// mounts), and optionally a directory whose children are streamed one at a time. Keeping the
/// child enumeration out of here is what bounds a Depth:1 PROPFIND on a huge folder in memory.
struct Plan {
    lead: Vec<Resource>,
    dir: Option<DirStream>,
}

fn propfind_plan(
    st: &AppState,
    ctx: &Ctx,
    depth: Depth,
    want: &PropFind,
) -> Result<Plan, ApiError> {
    let vfs = &ctx.snap.vfs;
    let vp = ctx.vpath.to_string();
    let vp = vp.trim_matches('/');
    let mounts = vfs.mount_children(&ctx.vpath, &ctx.id);
    let mount_res = |name: &str, root: &std::path::Path| Resource {
        href: href_of(&fp_vfs::join_rel(vp, name), true),
        name: name.to_owned(),
        is_dir: true,
        len: 0,
        mtime: std::fs::metadata(root).map_or(UNIX_EPOCH, |m| mtime_of(&m)),
        ctype: None,
        etag: None,
        quota: None,
        locks: Vec::new(),
    };

    let Node::Volume { .. } = vfs.lookup(&ctx.vpath) else {
        // above every volume: a virtual folder holding the mount points
        if mounts.is_empty() {
            return Err(ApiError::from_vfs(
                fp_vfs::VfsError::NotFound,
                ctx.signed_in(),
            ));
        }
        if depth == Depth::Infinity {
            return Err(ApiError::FiniteDepth);
        }
        let mut lead = vec![Resource {
            href: href_of(vp, true),
            name: ctx.vpath.name().to_owned(),
            is_dir: true,
            len: 0,
            mtime: SystemTime::now(),
            ctype: None,
            etag: None,
            quota: None,
            locks: Vec::new(),
        }];
        if depth == Depth::One {
            lead.extend(mounts.iter().map(|(n, v)| mount_res(n, &v.root)));
        }
        return Ok(Plan { lead, dir: None });
    };

    let r = ctx.resolve(Perms::empty())?;
    let md = r.metadata().map_err(ApiError::from_io)?;
    let is_dir = md.is_dir();
    if !is_dir && !r.perms.intersects(Perms::READ | Perms::GET) {
        return Err(crate::dispatch::missing(ctx, Perms::GET));
    }
    if is_dir && depth == Depth::Infinity {
        return Err(ApiError::FiniteDepth);
    }
    let wants_quota =
        matches!(want, PropFind::Props(p) if p.iter().any(|n| n.name.starts_with("quota-")));
    // (available, used), under the same `du_who` rule and `vmaxb` cap as the listing's line
    let quota = (is_dir && wants_quota)
        .then(|| crate::diskfree::of(&r, ctx.signed_in()))
        .flatten()
        .map(|(free, total)| (free, total.saturating_sub(free)));
    let lead = vec![resource(st, &r, &r.vpath(), ctx.vpath.name(), &md, quota)];

    let dir = (is_dir && depth == Depth::One).then(|| DirStream {
        readable: r.perms.contains(Perms::READ),
        show_dots: r.perms.contains(Perms::DOT),
        skip: mounts.keys().cloned().collect(),
        mounts: mounts.iter().map(|(n, v)| mount_res(n, &v.root)).collect(),
        r,
    });
    Ok(Plan { lead, dir })
}

fn resource(
    st: &AppState,
    r: &Resolved,
    vpath: &str,
    name: &str,
    md: &std::fs::Metadata,
    quota: Option<(u64, u64)>,
) -> Resource {
    let (len, mtime) = (md.len(), mtime_of(md));
    Resource {
        href: href_of(vpath, md.is_dir()),
        name: name.to_owned(),
        is_dir: md.is_dir(),
        len,
        mtime,
        ctype: (!md.is_dir()).then(|| crate::file::content_type(name, r, false)),
        etag: (!md.is_dir()).then(|| crate::file::etag(len, mtime)),
        quota,
        locks: st.locks.on(&lock_key(r)),
    }
}

fn entry_resource(st: &AppState, parent: &Resolved, vpath: &str, e: &EntryStat) -> Resource {
    let key = LockKey {
        root: parent.vol.root.clone(),
        rel: fp_vfs::join_rel(parent.rem.as_str(), &e.name),
    };
    Resource {
        href: href_of(vpath, e.is_dir),
        name: e.name.clone(),
        is_dir: e.is_dir,
        len: e.len,
        mtime: e.mtime,
        ctype: (!e.is_dir).then(|| crate::file::content_type(&e.name, parent, false)),
        etag: (!e.is_dir).then(|| crate::file::etag(e.len, e.mtime)),
        quota: None,
        locks: st.locks.on(&key),
    }
}

pub async fn propfind(st: &AppState, ctx: &Arc<Ctx>, body: Body) -> Result<Response, ApiError> {
    if dav_auth_required(ctx) {
        return Err(ApiError::Unauthorized);
    }
    let want = xml::propfind(&xml_body(body).await?).map_err(bad_xml)?;
    let depth = lock::depth(
        ctx.headers.get("depth").and_then(|v| v.to_str().ok()),
        Depth::Infinity,
    )
    .ok_or(ApiError::BadRequest("Depth must be 0, 1 or infinity"))?;
    // Resolve the plan first (cheap, bounded) so NotFound/Forbidden/FiniteDepth become a real
    // HTTP error before any 207 body is sent.
    let w2 = want.clone();
    let plan = blocking(st, ctx, move |st, ctx| propfind_plan(st, ctx, depth, &w2)).await?;

    // Serialise on the blocking pool, a piece at a time, enumerating directory children lazily so
    // a Depth:1 PROPFIND on a huge folder never buffers every Resource at once.
    let st2 = st.clone();
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    tokio::task::spawn_blocking(move || {
        let _busy = st2.busy();
        let mut ms = Multistatus::new();
        // emit one resource; returns false if the client has gone (stop early)
        let emit = |ms: &mut Multistatus, r: &Resource| -> bool {
            ms.add(r, &want);
            match ms.take_if(CHUNK) {
                Some(piece) => tx.blocking_send(Ok(piece.into())).is_ok(),
                None => true,
            }
        };
        for r in &plan.lead {
            if !emit(&mut ms, r) {
                return;
            }
        }
        if let Some(d) = plan.dir {
            if d.readable {
                match crate::listing::visible_entries(&d.r, d.show_dots) {
                    Ok(entries) => {
                        for e in &entries {
                            if d.skip.contains(&e.name) {
                                continue; // emitted as a mount point below
                            }
                            let child = fp_vfs::join_rel(&d.r.vpath(), &e.name);
                            let res = entry_resource(&st2, &d.r, &child, e);
                            if !emit(&mut ms, &res) {
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        // the target itself was already serialised; stop the body cleanly
                        tracing::warn!("propfind: listing children failed: {e:?}");
                    }
                }
            }
            for r in &d.mounts {
                if !emit(&mut ms, r) {
                    return;
                }
            }
        }
        let _ = tx.blocking_send(Ok(ms.finish().into()));
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Ok((
        StatusCode::MULTI_STATUS,
        [(header::CONTENT_TYPE, XML_CT)],
        Body::from_stream(stream),
    )
        .into_response())
}

// ---------------------------------------------------------------- PROPPATCH, MKCOL, DELETE

pub async fn proppatch(ctx: &Arc<Ctx>, body: Body) -> Result<Response, ApiError> {
    let r = ctx.resolve(Perms::WRITE)?;
    let names = xml::proppatch(&xml_body(body).await?).map_err(bad_xml)?;
    let href = href_of(&r.vpath(), ctx.trailing_slash);
    Ok(xml_reply(
        StatusCode::MULTI_STATUS,
        ms::proppatch_refused(&href, &names),
    ))
}

pub async fn mkcol(st: &AppState, ctx: &Arc<Ctx>, body: Body) -> Result<Response, ApiError> {
    let has_body = !axum::body::to_bytes(body, MAX_XML)
        .await
        .map_err(|_| ApiError::TooLarge)?
        .is_empty();
    if has_body {
        return Err(ApiError::Rejected(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "MKCOL with a body is not supported".into(),
        ));
    }
    blocking(st, ctx, |st, ctx| {
        let r = ctx.resolve(Perms::WRITE)?;
        let Some((parent, name)) = r.split_last() else {
            return Err(exists("the folder exists"));
        };
        let dir = parent
            .open_dir()
            .map_err(|_| conflict("the parent folder does not exist"))?;
        if dir.symlink_metadata(name).is_ok() {
            return Err(exists("the folder exists"));
        }
        check_lock(st, ctx, &r, false)?;
        check_membership(st, ctx, &parent)?; // the new folder is a member of its parent
        dir.create_dir(name).map_err(ApiError::from_io)?;
        tracing::info!("mkdir /{}", r.vpath());
        Ok(())
    })
    .await?;
    Ok(StatusCode::CREATED.into_response())
}

fn exists(m: &str) -> ApiError {
    ApiError::Rejected(StatusCode::METHOD_NOT_ALLOWED, m.into())
}

fn conflict(m: &str) -> ApiError {
    ApiError::Rejected(StatusCode::CONFLICT, m.into())
}

/// `DELETE` (WebDAV clients, curl): needs `d`; a folder goes with everything in it.
pub async fn delete(st: &AppState, ctx: &Arc<Ctx>) -> Result<Response, ApiError> {
    blocking(st, ctx, |st, ctx| {
        let r = ctx.resolve(Perms::DELETE)?;
        check_lock(st, ctx, &r, true)?;
        if let Some((parent, _)) = r.split_last() {
            check_membership(st, ctx, &parent)?; // removing r changes its parent's membership
        }
        st.up2k.delete(&ctx.snap.vfs, &r, &mut None)?;
        st.locks.forget_under(&lock_key(&r));
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------- COPY, MOVE

/// The `Destination` header as a vpath: an absolute URL (any host; Dolphin sends
/// `webdav://host/…`) or an absolute path, percent-decoded.
fn destination(ctx: &Ctx) -> Result<VPath, ApiError> {
    let raw = ctx
        .headers
        .get("destination")
        .and_then(|v| v.to_str().ok())
        .ok_or(ApiError::BadRequest("Destination header required"))?
        .trim();
    let path = match raw.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("/", |i| &rest[i..]),
        None => raw,
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    let dec = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .map_err(|_| ApiError::BadRequest("Destination is not UTF-8"))?;
    VPath::parse(dec.trim_matches('/')).map_err(|_| ApiError::BadRequest("bad Destination path"))
}

pub async fn copy_or_move(st: &AppState, ctx: &Arc<Ctx>, mv: bool) -> Result<Response, ApiError> {
    let dvp = destination(ctx)?;
    let overwrite = !ctx
        .headers
        .get("overwrite")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("f"));
    let replaced = blocking(st, ctx, move |st, ctx| {
        let need = if mv {
            Perms::READ | Perms::MOVE
        } else {
            Perms::READ
        };
        let src = ctx.resolve(need)?;
        if !ctx.in_share_scope(&dvp) {
            return Err(ApiError::Forbidden);
        }
        let fs = |e| ApiError::from_vfs(e, ctx.signed_in());
        let dst = ctx
            .snap
            .vfs
            .resolve(&dvp, &ctx.id, Perms::WRITE)
            .map_err(fs)?;
        if src.vol.root == dst.vol.root && src.rem == dst.rem {
            return Err(ApiError::Forbidden); // RFC 4918 9.8.5: source and destination are the same
        }
        let (dparent, dname) = dst
            .split_last()
            .ok_or_else(|| conflict("cannot replace a mount point"))?;
        let ddir = dparent
            .open_dir()
            .map_err(|_| conflict("the destination folder does not exist"))?;
        let exists = ddir.symlink_metadata(dname).is_ok();
        if exists && !overwrite {
            return Err(ApiError::Rejected(
                StatusCode::PRECONDITION_FAILED,
                "the destination exists (Overwrite: F)".into(),
            ));
        }
        if exists {
            ctx.snap
                .vfs
                .resolve(&dvp, &ctx.id, Perms::WRITE | Perms::DELETE)
                .map_err(fs)?;
        }
        if mv {
            check_lock(st, ctx, &src, true)?;
            if let Some((sparent, _)) = src.split_last() {
                check_membership(st, ctx, &sparent)?; // the move removes src from its parent
            }
        }
        check_lock(st, ctx, &dst, true)?;
        if !exists {
            // a new entry at the destination: it joins the destination folder's membership
            check_membership(st, ctx, &dparent)?;
        }
        let how = if exists {
            Existing::Replace
        } else {
            Existing::Refuse
        };
        if mv {
            st.up2k.mv(&ctx.snap.vfs, &src, &dst, how)?;
            st.locks.forget_under(&lock_key(&src));
        } else {
            st.up2k
                .cp(&ctx.snap.vfs, &ctx.id, &ctx.vpath, &src, &dst, how)?;
        }
        if exists {
            st.locks.forget_under(&lock_key(&dst));
        }
        Ok(exists)
    })
    .await?;
    Ok(if replaced {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::CREATED
    }
    .into_response())
}

// ---------------------------------------------------------------- LOCK, UNLOCK

pub async fn lock(st: &AppState, ctx: &Arc<Ctx>, body: Body) -> Result<Response, ApiError> {
    let info = xml::lockinfo(&xml_body(body).await?).map_err(bad_xml)?;
    let timeout = lock::timeout(ctx.headers.get("timeout").and_then(|v| v.to_str().ok()));
    let depth = lock::depth(
        ctx.headers.get("depth").and_then(|v| v.to_str().ok()),
        Depth::Infinity,
    );
    let depth_infinite = match depth {
        Some(Depth::Zero) => false,
        Some(Depth::Infinity) => true,
        _ => return Err(ApiError::BadRequest("LOCK Depth must be 0 or infinity")),
    };
    let (l, created) = blocking(st, ctx, move |st, ctx| {
        let r = ctx.resolve(Perms::WRITE)?;
        let key = lock_key(&r);
        let Some(info) = info else {
            // a refresh: the token comes in `If:`
            let l = st
                .locks
                .refresh(&key, &submitted(ctx), timeout)
                .map_err(|_| {
                    ApiError::Rejected(
                        StatusCode::PRECONDITION_FAILED,
                        "no such lock to refresh".into(),
                    )
                })?;
            return Ok((l, false));
        };
        let md = r.metadata();
        let is_dir = md.as_ref().is_ok_and(|m| m.is_dir());
        let href = href_of(&r.vpath(), is_dir);
        let l = st
            .locks
            .lock(key, href, &info, depth_infinite, holder(ctx), timeout)
            .map_err(lock_err)?;
        // locking a name that does not exist creates an empty file (RFC 4918 7.3)
        let mut created = false;
        if md.is_err() {
            let res = (|| {
                let (folder, name) = r.split_last().ok_or_else(|| conflict("cannot lock this"))?;
                folder
                    .open_dir()
                    .map_err(|_| conflict("the parent folder does not exist"))?;
                let req = StoreReq {
                    name,
                    replace: Replace::No,
                    size: Some(0),
                    lmod: None,
                };
                let who = uploader(ctx, &folder);
                st.up2k.store(
                    &folder,
                    &req,
                    &who,
                    std::iter::empty::<std::io::Result<Bytes>>(),
                )?;
                Ok::<_, ApiError>(())
            })();
            if let Err(e) = res {
                let _ = st.locks.unlock(&l.key, &l.token);
                return Err(e);
            }
            created = true;
        }
        Ok((l, created))
    })
    .await?;
    let mut resp = xml_reply(
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        ms::lock_reply(&l),
    );
    if let Ok(v) = HeaderValue::from_str(&format!("<{}>", l.token)) {
        resp.headers_mut().insert("lock-token", v);
    }
    Ok(resp)
}

pub async fn unlock(st: &AppState, ctx: &Arc<Ctx>) -> Result<Response, ApiError> {
    let token = ctx
        .headers
        .get("lock-token")
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_owned()
        })
        .filter(|t| !t.is_empty())
        .ok_or(ApiError::BadRequest("Lock-Token header required"))?;
    let r = ctx.resolve(Perms::WRITE)?;
    st.locks.unlock(&lock_key(&r), &token).map_err(lock_err)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------- PUT

/// For `PUT <folder>/<name>`: refuse when someone else's lock covers the target, and decide
/// whether an existing file is replaced: the volume says so (`daw`), or the client shows it is
/// a WebDAV client that means to overwrite (it holds a lock on the file, or sends `X-OC-Mtime`
/// like rclone's owncloud mode). Replacing still needs `d` (checked by up2k). Otherwise plain
/// `?replace` rules apply and an existing file is kept (atlas relies on that).
pub(crate) fn put_policy(
    st: &AppState,
    ctx: &Ctx,
    folder: &Resolved,
    name: &str,
    asked: Replace,
) -> Result<Replace, ApiError> {
    let key = LockKey {
        root: folder.vol.root.clone(),
        rel: fp_vfs::join_rel(folder.rem.as_str(), name),
    };
    let tokens = submitted(ctx);
    st.locks
        .check(&key, false, &holder(ctx), &tokens)
        .map_err(lock_err)?;
    // Creating a new file adds an internal member to `folder`, so honour a lock on the folder
    // itself (a depth-0 collection lock the target-file check above cannot see). A PUT that
    // overwrites an existing file does not change membership, so only check when it is new.
    let is_new = folder
        .open_dir()
        .and_then(|d| d.symlink_metadata(name))
        .is_err();
    if is_new {
        check_membership(st, ctx, folder)?;
    }
    let dav_client = folder.vol.flags.dav_replace
        || ctx.headers.contains_key("x-oc-mtime")
        || st.locks.submitted_for(&key, &tokens);
    Ok(if dav_client { Replace::Always } else { asked })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hrefs() {
        assert_eq!(href_of("", true), "/");
        assert_eq!(href_of("a b/c", true), "/a%20b/c/");
        assert_eq!(href_of("a/f#1.txt", false), "/a/f%231.txt");
    }
}

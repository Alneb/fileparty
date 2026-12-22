//! Writes that are not up2k: `PUT`, and the multipart `POST` forms (`act=bput|mkdir|new_md|
//! tput|zip`). File content always goes through [`fp_up2k::Up2k::store`]: a reserved name, a
//! `.PARTIAL` renamed into place when complete, an index row.

use std::fmt::Display;
use std::io;
use std::sync::Arc;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use fp_up2k::{Replace, StoreReq, Stored, Uploader};
use fp_vfs::{Perms, Resolved, VPath};
use futures_util::{Stream, StreamExt};
use serde_json::json;

use crate::AppState;
use crate::ctx::Ctx;
use crate::error::ApiError;
use crate::listing::quotep;
use crate::upload::uploader;

/// Feed an async byte stream to a blocking consumer through a small bounded channel. Frames
/// (hyper delivers tens to hundreds of KiB each) travel in batches of about [`BATCH`]: one
/// cross-thread wakeup per batch instead of per frame, which halved the server's CPU per
/// uploaded GiB. The frames themselves are not copied (the consumer writes each where it is).
/// Memory per request stays at about three batches; a slow disk slows the client down.
pub async fn pipe<S, E, F, T>(mut stream: S, f: F) -> Result<T, ApiError>
where
    S: Stream<Item = Result<Bytes, E>> + Unpin,
    E: Display,
    F: FnOnce(&mut dyn Iterator<Item = io::Result<Bytes>>) -> T + Send + 'static,
    T: Send + 'static,
{
    let (tx, mut rx) = tokio::sync::mpsc::channel::<io::Result<Vec<Bytes>>>(2);
    let consumer = tokio::task::spawn_blocking(move || {
        let mut batch = Vec::new().into_iter();
        let mut it = std::iter::from_fn(|| {
            loop {
                if let Some(b) = batch.next() {
                    return Some(Ok(b));
                }
                match rx.blocking_recv() {
                    // an empty batch is the producer's clean end (real batches are non-empty)
                    Some(Ok(v)) if v.is_empty() => return None,
                    Some(Ok(v)) => batch = v.into_iter(),
                    Some(Err(e)) => return Some(Err(e)),
                    // the producer future was dropped mid-body: never commit a truncated file
                    None => {
                        return Some(Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "upload body ended before the request did",
                        )));
                    }
                }
            }
        });
        f(&mut it)
    });
    let (mut acc, mut acc_len) = (Vec::new(), 0);
    while let Some(item) = stream.next().await {
        match item {
            Ok(b) => {
                acc_len += b.len();
                acc.push(b);
                if acc_len >= BATCH {
                    acc_len = 0;
                    if tx.send(Ok(std::mem::take(&mut acc))).await.is_err() {
                        break; // the consumer stopped (it reports why)
                    }
                }
            }
            // the body stream fails when the client goes away mid-request
            Err(e) => {
                let _ = tx
                    .send(Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        e.to_string(),
                    )))
                    .await;
                acc.clear();
                break;
            }
        }
    }
    if !acc.is_empty() {
        let _ = tx.send(Ok(acc)).await;
    }
    // The sentinel says "the body really ended"; without it a dropped request future looks like
    // a clean EOF to the consumer.
    let _ = tx.send(Ok(Vec::new())).await;
    drop(tx);
    consumer
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))
}

/// Target size of the batches [`pipe`] hands to its consumer.
const BATCH: usize = 512 << 10;

use crate::run::blocking;

/// `?replace` or a `replace` header (upstream checks the header for PUT, both for bput).
fn wants_replace(ctx: &Ctx) -> Replace {
    if ctx.query.has("replace") || ctx.headers.contains_key("replace") {
        Replace::Always
    } else {
        Replace::No
    }
}

/// The reply format a client asked for: `?want=url|json`, `?j`, or `Accept`.
#[derive(PartialEq)]
enum Want {
    Text,
    Json,
    Url,
}

fn want(ctx: &Ctx) -> Want {
    let w = ctx
        .query
        .get("want")
        .or_else(|| {
            ctx.headers
                .get(header::ACCEPT)
                .and_then(|v| v.to_str().ok())
        })
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match w.as_str() {
        "url" => Want::Url,
        "json" | "application/json" => Want::Json,
        _ if ctx.query.has("j") => Want::Json,
        _ => Want::Text,
    }
}

/// Absolute URL of a vpath, for upload replies (the Host header is only echoed when it looks
/// like a host).
pub(crate) fn abs_url(ctx: &Ctx, vpath: &str) -> String {
    format!("{}/{}", origin(ctx), quotep(vpath))
}

/// `http(s)://host` as the browser addressed us (`X-Forwarded-Proto` from the proxy); the Host
/// header is only echoed when it looks like a host.
pub(crate) fn origin(ctx: &Ctx) -> String {
    let https = ctx
        .headers
        .get("x-forwarded-proto")
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https"));
    format!("{}://{}", if https { "https" } else { "http" }, host(ctx))
}

/// The Host header when it looks like a host, else `localhost`.
pub(crate) fn host(ctx: &Ctx) -> &str {
    ctx.headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|h| {
            !h.is_empty()
                && h.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
        })
        .unwrap_or("localhost")
}

/// In share space through a share.
fn file_vpath(folder: &Resolved, name: &str) -> String {
    fp_vfs::join_rel(&folder.vpath(), name)
}

/// Bytes of a nameless upload looked at by `magic` (enough for every signature `infer` knows).
const MAGIC_PEEK: usize = 8192;

/// `magic`: `name` (generated, ending `.bin`) with the extension the content's signature says,
/// when it says one. Only the extension changes; unknown content stays `.bin`.
fn magic_name(name: &str, head: &[u8]) -> String {
    match infer::get(head) {
        Some(t) => format!(
            "{}.{}",
            name.strip_suffix(".bin").unwrap_or(name),
            t.extension()
        ),
        None => name.to_owned(),
    }
}

fn nameless(ctx: &Ctx) -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    format!(
        "put-{t:.6}-{}.bin",
        ctx.client_ip.to_string().replace(':', ".")
    )
}

/// `PUT <folder>/<name>` or `PUT <folder>/` (a generated name). An existing file is kept and
/// the upload renamed, unless `replace` and `d`.
pub async fn put(st: &AppState, ctx: &Arc<Ctx>, body: Body) -> Result<Response, ApiError> {
    let size = ctx
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let lmod = ctx
        .headers
        .get("x-oc-mtime")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<f64>().ok())
        .map(|f| f as i64);
    let c = ctx.clone();
    let (folder, name, generated) = blocking(move || {
        if c.trailing_slash || c.vpath.is_root() {
            return Ok((c.resolve(Perms::WRITE)?, nameless(&c), true));
        }
        let parent = c.vpath.parent().unwrap_or_default();
        let folder = c
            .snap
            .vfs
            .resolve(&parent, &c.id, Perms::WRITE)
            .map_err(|e| ApiError::from_vfs(e, c.signed_in()))?;
        let name = c.vpath.name().to_owned();
        // PUT to an existing folder without the slash: into it
        let is_dir = folder
            .open_dir()
            .and_then(|d| d.metadata(&name))
            .is_ok_and(|m| m.is_dir());
        if is_dir {
            return Ok((c.resolve(Perms::WRITE)?, nameless(&c), true));
        }
        Ok((folder, name, false))
    })
    .await?;
    // `magic`: a generated name gets the extension the content says, not `.bin`
    let mut stream = body.into_data_stream();
    let mut head: Vec<Bytes> = Vec::new();
    let name = if generated && folder.vol.flags.naming.magic {
        let mut seen = 0usize;
        while seen < MAGIC_PEEK {
            match stream.next().await {
                Some(Ok(b)) => {
                    seen += b.len();
                    head.push(b);
                }
                Some(Err(e)) => {
                    return Err(ApiError::Invalid(format!("upload interrupted: {e}")));
                }
                None => break,
            }
        }
        let first: Vec<u8> = head
            .iter()
            .flat_map(|b| b.iter().copied())
            .take(MAGIC_PEEK)
            .collect();
        magic_name(&name, &first)
    } else {
        name
    };
    // what was peeked goes first, then the rest of the body, unchanged
    let body = futures_util::stream::iter(head.into_iter().map(Ok::<_, axum::Error>)).chain(stream);

    crate::upload::check_view(&folder, &name)?;
    let name = crate::upload::stored_name(&folder, &name);
    let req_replace = crate::dav::put_policy(st, ctx, &folder, &name, wants_replace(ctx))?;
    let who = uploader(ctx, &folder);
    let up = st.up2k.clone();
    let _busy = st.busy();
    let f2 = folder.clone();
    let stored = pipe(body, move |it| {
        let req = StoreReq {
            name: &name,
            replace: req_replace,
            size,
            lmod,
        };
        up.store(&f2, &req, &who, it)
    })
    .await??;
    let url = abs_url(ctx, &file_vpath(&folder, &stored.name));
    let mut resp = match want(ctx) {
        Want::Url => url.clone().into_response(),
        Want::Json => Json(json!({
            "fileurl": url,
            "filesz": stored.size,
            "sha512": stored.sha_hex56(),
            "sha_b64": stored.sha_b64(),
        }))
        .into_response(),
        Want::Text => format!(
            "{}\n{}\n{}\n{url}\n",
            stored.size,
            stored.sha_b64(),
            stored.sha_hex56()
        )
        .into_response(),
    };
    *resp.status_mut() = StatusCode::CREATED;
    if let Ok(v) = HeaderValue::from_str(&url) {
        resp.headers_mut().insert(header::LOCATION, v);
    }
    Ok(resp)
}

/// Read a small text field (form values), at most `max` bytes.
pub(crate) async fn text_field(
    field: multer::Field<'static>,
    max: usize,
) -> Result<String, ApiError> {
    let mut field = field;
    let mut buf = Vec::new();
    while let Some(c) = field
        .chunk()
        .await
        .map_err(|e| ApiError::Invalid(format!("bad form data: {e}")))?
    {
        buf.extend_from_slice(&c);
        if buf.len() > max {
            return Err(ApiError::TooLarge);
        }
    }
    String::from_utf8(buf).map_err(|_| ApiError::BadRequest("form value is not UTF-8"))
}

pub(crate) async fn next_field(
    mp: &mut multer::Multipart<'static>,
) -> Result<Option<multer::Field<'static>>, ApiError> {
    mp.next_field()
        .await
        .map_err(|e| ApiError::Invalid(format!("bad form data: {e}")))
}

async fn require(
    mp: &mut multer::Multipart<'static>,
    key: &str,
    max: usize,
) -> Result<String, ApiError> {
    match next_field(mp).await? {
        Some(f) if f.name() == Some(key) => text_field(f, max).await,
        _ => Err(ApiError::Invalid(format!("expected field {key:?}"))),
    }
}

/// `POST` `multipart/form-data`: the first field is `act` (or a file, meaning `bput`).
pub async fn multipart(st: &AppState, ctx: &Arc<Ctx>, body: Body) -> Result<Response, ApiError> {
    let ctype = ctx
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let boundary = multer::parse_boundary(ctype)
        .map_err(|_| ApiError::BadRequest("multipart without a boundary"))?;
    let mut mp = multer::Multipart::new(body.into_data_stream(), boundary);
    let first = next_field(&mut mp)
        .await?
        .ok_or(ApiError::BadRequest("empty form"))?;
    let (act, pending) = match first.name() {
        Some("act") => (text_field(first, 64).await?, None),
        Some("f") if first.file_name().is_some() => ("bput".to_owned(), Some(first)),
        _ => return Err(ApiError::BadRequest("expected field \"act\"")),
    };
    // account forms belong to `/`, behind the login (share_visit.rs)
    if ctx.in_share() && crate::share_visit::MANAGEMENT_ACTS.contains(&act.as_str()) {
        return Err(ApiError::NotInShare);
    }
    match act.as_str() {
        "bput" | "uput" => bput(st, ctx, mp, pending).await,
        "mkdir" => {
            let name = require(&mut mp, "name", 512).await?;
            mkdir(ctx, &name).await
        }
        "new_md" => {
            let name = require(&mut mp, "name", 512).await?;
            new_md(st, ctx, &name).await
        }
        "tput" => tput(st, ctx, mp).await,
        "login" => crate::pages::login(ctx, mp).await,
        "logout" => crate::pages::logout(ctx, mp).await,
        "chpw" => crate::pages::chpw(ctx, mp).await,
        "zip" => {
            let files = require(&mut mp, "files", 1024 * 1024).await?;
            zip_selection(st, ctx, &files).await
        }
        other => Err(ApiError::Rejected(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("invalid action {other:?}"),
        )),
    }
}

/// Multipart upload: every `f` field is a file, stored into the request folder.
async fn bput(
    st: &AppState,
    ctx: &Arc<Ctx>,
    mut mp: multer::Multipart<'static>,
    mut pending: Option<multer::Field<'static>>,
) -> Result<Response, ApiError> {
    let c = ctx.clone();
    let folder = blocking(move || c.resolve(Perms::WRITE)).await?;
    let replace = wants_replace(ctx);
    let t0 = std::time::Instant::now();
    let _busy = st.busy();
    let mut files: Vec<(String, Stored)> = Vec::new();
    loop {
        let field = match pending.take() {
            Some(f) => f,
            None => match next_field(&mut mp).await? {
                Some(f) => f,
                None => break,
            },
        };
        let Some(orig) = field.file_name().map(str::to_owned) else {
            continue; // stray form values
        };
        if field.name() != Some("f") {
            continue;
        }
        // browsers send a bare name; old ones a path
        let name = orig.rsplit(['/', '\\']).next().unwrap_or(&orig).to_owned();
        crate::upload::check_view(&folder, &name)?;
        let name = crate::upload::stored_name(&folder, &name);
        let (up, f2, who) = (st.up2k.clone(), folder.clone(), uploader(ctx, &folder));
        let stored = pipe(field, move |it| {
            let req = StoreReq {
                name: &name,
                replace,
                size: None,
                lmod: None,
            };
            up.store(&f2, &req, &who, it)
        })
        .await??;
        files.push((orig, stored));
    }
    if files.is_empty() {
        return Err(ApiError::BadRequest("no files in the upload"));
    }
    let total: u64 = files.iter().map(|(_, s)| s.size).sum();
    let mbps = total as f64 / 1048576.0 / t0.elapsed().as_secs_f64().max(1e-3);
    let parts: Vec<serde_json::Value> = files
        .iter()
        .map(|(orig, s)| {
            let vp = file_vpath(&folder, &s.name);
            json!({
                "url": abs_url(ctx, &vp),
                "sz": s.size,
                "fn": s.name,
                "fn_orig": orig,
                "path": format!("/{}", quotep(&vp)),
                "sha512": s.sha_hex56(),
                "sha_b64": s.sha_b64(),
            })
        })
        .collect();
    let mut resp = match want(ctx) {
        Want::Url => parts
            .iter()
            .map(|p| p["url"].as_str().unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n")
            .into_response(),
        Want::Json => {
            let mut j = json!({
                "status": "OK",
                "sz": total,
                "mbps": (mbps * 1000.0).round() / 1000.0,
                "files": parts,
            });
            if files.len() == 1 {
                j["fileurl"] = j["files"][0]["url"].clone();
            }
            Json(j).into_response()
        }
        Want::Text => {
            let mut msg = format!("OK // {total} bytes // {mbps:.3} MiB/s\n");
            for p in &parts {
                msg += &format!(
                    "sha512: {} // {} // {} bytes // {}\n",
                    p["sha512"].as_str().unwrap_or_default(),
                    p["sha_b64"].as_str().unwrap_or_default(),
                    p["sz"],
                    p["path"].as_str().unwrap_or_default()
                );
            }
            msg.into_response()
        }
    };
    *resp.status_mut() = StatusCode::CREATED;
    Ok(resp)
}

/// A folder name from a form: one or more plain segments below the request folder.
fn child_vpath(ctx: &Ctx, name: &str) -> Result<VPath, ApiError> {
    let bad = name.is_empty()
        || name.chars().any(char::is_control)
        || name.split('/').any(|s| s == ".." || s == ".");
    if bad {
        return Err(ApiError::BadRequest("invalid name"));
    }
    VPath::parse(&format!("{}/{name}", ctx.vpath)).map_err(|_| ApiError::BadRequest("invalid name"))
}

/// `act=mkdir name=`: 201 with the new folder in `Location` and `X-New-Dir` (never a redirect
/// status: the UI treats 3xx as a sign-in gateway).
async fn mkdir(ctx: &Arc<Ctx>, name: &str) -> Result<Response, ApiError> {
    let vp = child_vpath(ctx, name)?;
    let c = ctx.clone();
    let vp2 = vp.clone();
    blocking(move || {
        let r = c
            .snap
            .vfs
            .resolve(&vp2, &c.id, Perms::WRITE)
            .map_err(|e| ApiError::from_vfs(e, c.signed_in()))?;
        if r.metadata().is_ok() {
            return Err(ApiError::Rejected(
                StatusCode::METHOD_NOT_ALLOWED,
                format!("folder \"/{vp2}\" already exists"),
            ));
        }
        r.create_dir_all().map_err(ApiError::from_io)
    })
    .await?;
    let q = format!("/{}", quotep(vp.as_str()));
    let mut resp = (StatusCode::CREATED, format!("created {q}\n")).into_response();
    if let Ok(v) = HeaderValue::from_str(&q) {
        resp.headers_mut().insert(header::LOCATION, v.clone());
        resp.headers_mut().insert("x-new-dir", v);
    }
    Ok(resp)
}

/// Without `d`, only these extensions may be created or overwritten by editing (upstream
/// `rw_edit`, default `md`).
const RW_EDIT: &[&str] = &["md"];

fn edit_allowed(perms: Perms, name: &str) -> bool {
    perms.contains(Perms::DELETE)
        || name
            .rsplit_once('.')
            .is_some_and(|(_, e)| RW_EDIT.contains(&e.to_ascii_lowercase().as_str()))
}

/// `act=new_md name=`: an empty file to edit.
async fn new_md(st: &AppState, ctx: &Arc<Ctx>, name: &str) -> Result<Response, ApiError> {
    let c = ctx.clone();
    let folder = blocking(move || c.resolve(Perms::WRITE)).await?;
    if !edit_allowed(folder.perms, name) {
        return Err(ApiError::Invalid(
            "you can only create md files because you don't have the delete-permission".into(),
        ));
    }
    crate::upload::check_view(&folder, name)?;
    let name = crate::upload::stored_name(&folder, name);
    let (up, f2, who, name2) = (
        st.up2k.clone(),
        folder.clone(),
        uploader(ctx, &folder),
        name,
    );
    let _busy = st.busy();
    let stored = blocking(move || {
        let req = StoreReq {
            name: &name2,
            replace: Replace::Skip,
            size: Some(0),
            lmod: None,
        };
        Ok(up.store(&f2, &req, &who, std::iter::empty::<io::Result<&[u8]>>())?)
    })
    .await?;
    let vp = file_vpath(&folder, &stored.name);
    let loc = format!("/{}?edit", quotep(&vp));
    let mut resp = (StatusCode::CREATED, format!("created /{}\n", quotep(&vp))).into_response();
    if let Ok(v) = HeaderValue::from_str(&loc) {
        resp.headers_mut().insert(header::LOCATION, v);
    }
    Ok(resp)
}

/// `act=tput lastmod= body=`: save a text file from the editor. `lastmod` (ms, or -1 to skip)
/// must match the file's, else `{"ok": false}` with the server's. The old version is kept in
/// the volume's hist folder.
async fn tput(
    st: &AppState,
    ctx: &Arc<Ctx>,
    mut mp: multer::Multipart<'static>,
) -> Result<Response, ApiError> {
    let lastmod: i64 = require(&mut mp, "lastmod", 16)
        .await?
        .trim()
        .parse()
        .map_err(|_| ApiError::BadRequest("could not read lastmod from request"))?;
    let c = ctx.clone();
    let (folder, name, srv_ms) = blocking(move || {
        let file = c.resolve(Perms::READ | Perms::WRITE)?;
        let (folder, name) = file
            .split_last()
            .ok_or(ApiError::BadRequest("not a file"))?;
        let name = name.to_owned();
        let srv_ms = folder
            .open_dir()
            .and_then(|d| d.metadata(&name))
            .ok()
            .filter(|m| m.is_file())
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.into_std().duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64);
        Ok((folder, name, srv_ms))
    })
    .await?;
    if !edit_allowed(folder.perms, &name) {
        return Err(ApiError::Invalid(
            "you can only edit md files because you don't have the delete-permission".into(),
        ));
    }
    if let Some(srv) = srv_ms {
        // upstream: equal, or within the same second when the filesystem has 1 s precision
        let same = lastmod == -1
            || lastmod == srv
            || (srv % 1000 == 0 && lastmod > srv && lastmod - srv < 1000);
        if !same {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            return Ok(Json(json!({"ok": false, "lastmod": srv, "now": now})).into_response());
        }
    }
    let field = match next_field(&mut mp).await? {
        Some(f) if f.name() == Some("body") => f,
        _ => return Err(ApiError::BadRequest("expected field \"body\"")),
    };
    let _busy = st.busy();
    let (up, f2) = (st.up2k.clone(), folder.clone());
    // the extension rule above is the permission check; the store may overwrite
    let who = Uploader {
        may_delete: true,
        ..uploader(ctx, &folder)
    };
    let name2 = name.clone();
    let had_old = srv_ms.is_some();
    let stored = pipe(field, move |it| -> Result<Stored, ApiError> {
        if had_old {
            backup_version(&f2, &name2).map_err(ApiError::from_io)?;
        }
        let req = StoreReq {
            name: &name2,
            replace: Replace::Always,
            size: None,
            lmod: None,
        };
        Ok(up.store(&f2, &req, &who, it)?)
    })
    .await??;
    let ms = folder
        .open_dir()
        .and_then(|d| d.metadata(&stored.name))
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.into_std().duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64);
    Ok(Json(json!({
        "ok": true,
        "lastmod": ms,
        "size": stored.size,
        "sha512": stored.sha_hex56(),
    }))
    .into_response())
}

/// Keep the previous version of an edited file: `<hist>/md/<folder hash>/<stem>.<mtime>.<ext>`
/// (upstream `md_hist=v`; its default, a `.hist` subfolder next to the file, would collide with
/// the index folder at a volume root). The newest [`MD_KEEP`] versions are kept.
fn backup_version(folder: &Resolved, name: &str) -> io::Result<()> {
    use sha2::{Digest, Sha512};
    const MD_KEEP: usize = 32;
    let dir = folder.open_dir()?;
    let Ok(mut src) = dir.open(name) else {
        return Ok(()); // gone meanwhile: nothing to keep
    };
    let mtime = src
        .metadata()?
        .modified()?
        .into_std()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let key: String = Sha512::digest(folder.rem.as_str().as_bytes())[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let dst_dir = folder.vol.hist.join("md").join(key);
    std::fs::create_dir_all(&dst_dir)?;
    std::fs::write(dst_dir.join("dir.txt"), folder.rem.as_str())?;
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "md"));
    let dst = dst_dir.join(format!("{stem}.{mtime:.3}.{ext}"));
    io::copy(&mut src, &mut std::fs::File::create(&dst)?)?;
    let prefix = format!("{stem}.");
    let mut olds: Vec<_> = std::fs::read_dir(&dst_dir)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&prefix) && n.ends_with(&format!(".{ext}")))
        .collect();
    olds.sort();
    while olds.len() > MD_KEEP {
        let _ = std::fs::remove_file(dst_dir.join(olds.remove(0)));
    }
    Ok(())
}

/// `act=zip files=<names, one per line>` with `?zip`/`?tar`: an archive of a selection.
/// upstream's stock UI percent-encodes the names, ours does not: both forms are accepted.
async fn zip_selection(st: &AppState, ctx: &Arc<Ctx>, files: &str) -> Result<Response, ApiError> {
    let fmt = fp_archive::Format::from_query(ctx.query.get("zip"), ctx.query.get("tar"))
        .ok_or_else(|| {
            ApiError::Rejected(
                StatusCode::UNPROCESSABLE_ENTITY,
                "need zip or tar keyword".into(),
            )
        })?;
    let mut names = Vec::new();
    for n in files
        .replace('\r', "")
        .split('\n')
        .filter(|n| !n.is_empty())
    {
        let n = n.trim_end_matches('/');
        names.push(n.to_owned());
        if let Ok(d) = percent_encoding::percent_decode_str(n).decode_utf8() {
            names.push(d.into_owned());
        }
    }
    if names.is_empty() {
        return Err(ApiError::Rejected(
            StatusCode::UNPROCESSABLE_ENTITY,
            "need files list".into(),
        ));
    }
    crate::archive::folder_with(st, ctx, fmt, Some(names)).await
}
